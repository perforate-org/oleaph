//! What the members of a committee send each other, so that each holds
//! the blocks the others made.
//!
//! A member shows every other each block it makes, and with it its own
//! blocks before that the other is not known to hold ([`Reach`]). The
//! others' blocks their authors show, and no one else unasked: they come
//! to a member once, however late.
//! What is missing a member asks for by name, and the blocks that
//! would show a claim it cannot check, which nothing names, by their
//! round, of the member that claims ([`asks`], [`answer`]).
//!
//! A block that is lost and that nothing refers to yet, the last of a
//! member that rests most of all, no name asks for. The member that
//! waits for it tells by its own clock that it is late, and asks its
//! author ([`Waits`]); and now and then each member says how far it
//! holds every author's blocks, and is sent what it has lacked since it
//! last said so ([`Message::Holds`], [`Reach::told`]).
//!
//! One that stood still for a while finds all that the others sent
//! meanwhile at once, one author's before another's: the blocks lack each
//! other, and are on their way. Asked for, each would come many times over,
//! and take longer to take in than it was still. So while it catches up and
//! an author's blocks come, it asks for none of theirs that are yet to come
//! ([`Waits::to_ask`]). Nor does a member that is slower than the others ask
//! for what came to its node and waits for it to take in: it asks for what
//! it lacks once it took in all that had come when it first lacked it.
//! One further behind asks for none of the blocks of now, nor for those they
//! refer to one round after another back to where it is: these come to it in
//! bursts, from the earliest on. It asks by name for what it lacks next when
//! no burst brings it on.
//!
//! A member far behind lacks more than a message carries, and the others
//! make more meanwhile. Once it took in a whole burst of one's blocks it
//! asks that one for the next at once ([`Message::More`],
//! [`Reach::onward`]): it comes nearer by a burst of each author's a
//! round trip, however fast the rounds go by. One that starts again at a
//! state it took asks every other so for the first: what it says it holds
//! would bring it none before it said so twice.
//!
//! The commands a block names and does not carry go apart from it
//! ([`Message::Parcel`]): their author sends them before the block,
//! and a member that holds the block without them asks for them
//! ([`Message::Need`]).
//!
//! Those it does carry go ahead of it, section by section, as they come to
//! wait for it ([`Message::Section`]), and the block follows with their
//! names ([`Message::Lean`]). They come in that order, so a member that
//! lacks a section when the block comes was never to get it: it asks for
//! the block, which then comes whole.
//!
//! A member that let go of the blocks another still lacks cannot bring
//! it up by blocks. It shows the committee's word for a ledger it
//! applied, and what that ledger says of the state kept last before it
//! ([`Message::State`]); the other takes that state in its parts
//! ([`Message::Part`], [`Message::Manifest`], [`Message::Chunk`]), and
//! starts again from it.
//!
//! Nothing here sends: a [`Message`] goes over whatever carries the
//! committee's blocks.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};

use oleaph_beacon::Talk;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::NodeId;
use oleaph_crypto::merkle::{Digest, Path};

use super::core::{Core, Step};
use super::{Block, Carried, Lean, Parcel, Section, Vertex};
use super::{BlockId, Cited, Nonce, Round, Stay};
use crate::Time;
use crate::checkpoint::{Height, Manifest, Part, Succession, Tips};
use crate::replica::Portion;
use crate::vertex::BlockHeader;
use crate::view::Epoch;
use crate::wire::{put_count, put_node, read_count, read_node};

/// The most authors a message says how far it holds the blocks of.
pub const AUTHORS: usize = 1024;

const BLOCKS_TAG: u8 = 0;
const WANT_TAG: u8 = 1;
const ROUND_TAG: u8 = 2;
const HOLDS_TAG: u8 = 3;
const ALL_TAG: u8 = 4;
const PARCEL_TAG: u8 = 5;
const NEED_TAG: u8 = 6;
const STATE_TAG: u8 = 7;
const PART_TAG: u8 = 8;
const MANIFEST_TAG: u8 = 9;
const CHUNK_TAG: u8 = 10;
const SITS_TAG: u8 = 11;
const SUCCEEDED_TAG: u8 = 12;
const AWAITS_TAG: u8 = 13;
const PORTIONS_TAG: u8 = 14;
const MORE_TAG: u8 = 15;
const SECTION_TAG: u8 = 16;
const LEAN_TAG: u8 = 17;
const ASKS_TAG: u8 = 18;
const STAYS_TAG: u8 = 19;
const POST_TAG: u8 = 20;
const TALK_TAG: u8 = 21;

/// What follows the height in a [`Message::Part`] that asks for the
/// manifest, for a chunk, and for some of the keys.
const OF_MANIFEST: u8 = 0;
const OF_CHUNK: u8 = 1;
const OF_KEYS: u8 = 2;

/// A message between the members of a committee.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Message {
    /// Blocks, each after those it refers to that come with it.
    Blocks(Vec<Block>),
    /// Asks for the blocks of these names.
    Want(BTreeSet<BlockId>),
    /// Asks for the blocks this member made in this round: every one the
    /// receiver holds, should the member have made more than one.
    Round(NodeId, Round),
    /// Asks for the blocks of this round the receiver holds, whoever
    /// made them: a burst at most.
    All(Round),
    /// The first round the sender keeps blocks of, and how far it holds
    /// each author's: up to which round, of each it holds any of. The
    /// receiver sends what it holds beyond ([`Reach::told`]).
    Holds(Round, BTreeMap<NodeId, Round>),
    /// The same, once the sender took in a whole burst of the receiver's, or
    /// starts again at a state it took: it asks for the next at once
    /// ([`Reach::onward`]).
    More(Round, BTreeMap<NodeId, Round>),
    /// Some of the commands that a block the sender is to make next, or
    /// makes now, carries.
    Section(Section),
    /// A block the sender made, with the names of its sections, which the
    /// sender sent before it.
    Lean(Box<Lean>),
    /// The commands a block names and does not carry.
    Parcel(Parcel),
    /// Asks for the parcel of this name.
    Need(Carried),
    /// The committee's word for a ledger the sender applied, and what
    /// that ledger's root says of the shard: the state kept last before
    /// it, which the sender holds. It goes to a member that lacks blocks
    /// the sender let go.
    State(Box<Stated>),
    /// Asks for a part of the state kept at this height.
    Part(Height, Part),
    /// The manifest of the state kept at this height.
    Manifest(Height, Manifest),
    /// The chunk of this index of the state kept at this height.
    Chunk(Height, u32, Vec<u8>),
    /// What makes the subtree this leads to, in the tree over the keys of
    /// the state kept at this height: subtrees side by side, or itself.
    Portions(Height, Path, Vec<Portion>),
    /// The epoch the sender sits in. A receiver in a later one shows it
    /// how its epoch ended ([`Message::Succeeded`]).
    Sits(Epoch),
    /// Asks whether the receiver has not gone on from this epoch: it
    /// answers once it sits there ([`Message::Stays`]).
    Asks(Epoch, Nonce),
    /// The sender has not gone on from the epoch it was asked of last.
    Stays(Box<Stay>),
    /// An order by which the committee changes itself or its shard, as it
    /// encodes, that the sender signed and that no height it applied holds
    /// yet: the receiver offers it in its own blocks as well.
    Post(Vec<u8>),
    /// What the sender has to say of the secrets that random values of heights
    /// are made of.
    Talk(Talk),
    /// How an epoch ended, on the word of the members of its committee
    /// that the sender knows closed it. Those that closed it bring each
    /// other's together with it; with a quorum's it shows a member that
    /// still sits in that epoch who decides next, before the state it is
    /// to take.
    Succeeded(Box<Succession>),
    /// The sender holds no state of the shard and can apply no block:
    /// a receiver shows it the last state it holds whole
    /// ([`Message::State`]).
    Awaits,
}

impl Message {
    /// The message that says how far `core`'s member holds each
    /// author's blocks: what it sends the others now and then, and one
    /// it has a connection to again, to be sent what it missed.
    #[must_use]
    pub fn holds(core: &Core) -> Self {
        Self::Holds(core.first_kept(), core.holds())
    }

    /// The message that asks for the next burst of blocks beyond those
    /// `core`'s member holds.
    #[must_use]
    pub fn more(core: &Core) -> Self {
        Self::More(core.first_kept(), core.holds())
    }

    /// The blocks, the section or the parcel it brings, or else the message as it is.
    ///
    /// # Errors
    ///
    /// Returns the message when it brings none of them.
    pub fn supply(self) -> Result<Supply, Self> {
        match self {
            Self::Blocks(blocks) => Ok(Supply::Blocks(blocks)),
            Self::Section(section) => Ok(Supply::Section(section)),
            Self::Lean(lean) => Ok(Supply::Lean(lean)),
            Self::Parcel(parcel) => Ok(Supply::Parcel(parcel)),
            other @ (Self::Want(_)
            | Self::Round(..)
            | Self::All(_)
            | Self::Holds(..)
            | Self::More(..)
            | Self::Need(_)
            | Self::State(_)
            | Self::Part(..)
            | Self::Manifest(..)
            | Self::Chunk(..)
            | Self::Portions(..)
            | Self::Sits(_)
            | Self::Asks(..)
            | Self::Stays(_)
            | Self::Post(_)
            | Self::Talk(_)
            | Self::Succeeded(_)
            | Self::Awaits) => Err(other),
        }
    }

    /// The messages that ask for the blocks of `names`, a burst each.
    #[must_use]
    pub fn wants(names: impl IntoIterator<Item = BlockId>) -> Vec<Self> {
        let names: Vec<BlockId> = names.into_iter().collect();
        names
            .chunks(BURST)
            .map(|names| Self::Want(names.iter().copied().collect()))
            .collect()
    }

    /// The message that sends the parcel `block` names, which `core`'s
    /// member holds: what goes before the block, so that the receiver
    /// need not ask for it.
    #[must_use]
    pub fn parcel(core: &Core, block: &Block) -> Option<Self> {
        let named = block.header().payload().apart()?;
        core.parcel(named).cloned().map(Self::Parcel)
    }

    /// Writes it to `out`: a tag, then for blocks their count, `u32`,
    /// and each ([`Block::encode`]), for names their count and each, and
    /// for a member's round the member and the round, a `u64` each, for
    /// a round the round, and for how far blocks are held the first round
    /// kept, then the count of authors and each with its round, for a
    /// section the count of its bytes and the bytes, for a block without its
    /// commands the block ([`Lean::encode`]), for a
    /// parcel or an order the count of its bytes and the bytes, for a talk what
    /// [`Talk::encode`] writes, and for a parcel's name
    /// its length, `u32`, and its hash; for a state the certificate and the outline, for a
    /// part of one its height and whether the manifest, which chunk or
    /// the way to which subtree, and for a manifest or a chunk the height,
    /// then the manifest, or the index and the bytes with their count; for
    /// a subtree the height and the way to it, then the count of the
    /// subtrees in it and each ([`Twig::encode`](oleaph_crypto::merkle::Twig::encode)), or of its leaves and
    /// each label and content with its length.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&[self.tag()])?;
        match self {
            Self::Blocks(blocks) => {
                put_count(out, blocks.len())?;
                blocks.iter().try_for_each(|block| block.encode(out))
            }
            Self::Want(names) => {
                put_count(out, names.len())?;
                names
                    .iter()
                    .try_for_each(|name| out.write_all(name.as_bytes()))
            }
            Self::Round(author, round) => {
                put_node(out, *author)?;
                out.write_all(&round.get().to_le_bytes())
            }
            Self::All(round) => out.write_all(&round.get().to_le_bytes()),
            Self::Holds(first, held) | Self::More(first, held) => put_held(out, *first, held),
            Self::Section(section) => put_bytes(out, section.packed()),
            Self::Lean(lean) => lean.encode(out),
            Self::Parcel(parcel) => put_bytes(out, parcel.packed()),
            Self::Need(named) => {
                out.write_all(&named.size().to_le_bytes())?;
                out.write_all(named.digest().as_bytes())
            }
            Self::State(stated) => stated.encode(out),
            Self::Part(height, part) => {
                out.write_all(&height.get().to_le_bytes())?;
                match part {
                    Part::Chunk(index) => {
                        out.write_all(&[OF_CHUNK])?;
                        out.write_all(&index.to_le_bytes())
                    }
                    Part::Manifest => out.write_all(&[OF_MANIFEST]),
                    Part::Keys(way, tips) => {
                        out.write_all(&[OF_KEYS])?;
                        way.encode(out)?;
                        tips.encode(out)
                    }
                }
            }
            Self::Manifest(height, manifest) => {
                out.write_all(&height.get().to_le_bytes())?;
                manifest.encode(out)
            }
            Self::Chunk(height, index, bytes) => {
                out.write_all(&height.get().to_le_bytes())?;
                out.write_all(&index.to_le_bytes())?;
                put_bytes(out, bytes)
            }
            Self::Portions(height, way, portions) => {
                out.write_all(&height.get().to_le_bytes())?;
                way.encode(out)?;
                put_count(out, portions.len())?;
                portions.iter().try_for_each(|portion| portion.encode(out))
            }
            Self::Sits(epoch) => out.write_all(&epoch.get().to_le_bytes()),
            Self::Asks(epoch, nonce) => {
                out.write_all(&epoch.get().to_le_bytes())?;
                out.write_all(nonce.as_bytes())
            }
            Self::Stays(stay) => stay.encode(out),
            Self::Post(order) => put_bytes(out, order),
            Self::Talk(talk) => talk.encode(out),
            Self::Succeeded(succession) => succession.encode(out),
            Self::Awaits => Ok(()),
        }
    }

    /// What it starts with.
    const fn tag(&self) -> u8 {
        match self {
            Self::Blocks(_) => BLOCKS_TAG,
            Self::Want(_) => WANT_TAG,
            Self::Round(..) => ROUND_TAG,
            Self::Holds(..) => HOLDS_TAG,
            Self::All(_) => ALL_TAG,
            Self::Parcel(_) => PARCEL_TAG,
            Self::Need(_) => NEED_TAG,
            Self::State(_) => STATE_TAG,
            Self::Part(..) => PART_TAG,
            Self::Manifest(..) => MANIFEST_TAG,
            Self::Chunk(..) => CHUNK_TAG,
            Self::Sits(_) => SITS_TAG,
            Self::Asks(..) => ASKS_TAG,
            Self::Stays(_) => STAYS_TAG,
            Self::Post(_) => POST_TAG,
            Self::Talk(_) => TALK_TAG,
            Self::Succeeded(_) => SUCCEEDED_TAG,
            Self::Awaits => AWAITS_TAG,
            Self::Portions(..) => PORTIONS_TAG,
            Self::More(..) => MORE_TAG,
            Self::Section(_) => SECTION_TAG,
            Self::Lean(_) => LEAN_TAG,
        }
    }

    /// Reads a message written by [`Message::encode`].
    ///
    /// # Errors
    ///
    /// When the bytes end early or go on, a part is none, it carries or
    /// asks for more than [`BURST`], it names more than [`AUTHORS`] or
    /// not each once, in order, or its bytes are no parcel or section.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let tag: u8 = reader.read()?;
        let message = match tag {
            BLOCKS_TAG => {
                let mut blocks = Vec::new();
                for _ in 0..burst(&mut reader)? {
                    blocks.push(Block::decode(&mut reader)?);
                }
                Self::Blocks(blocks)
            }
            WANT_TAG => {
                let mut names = BTreeSet::new();
                for _ in 0..burst(&mut reader)? {
                    let _new = names.insert(BlockId::new(reader.read()?));
                }
                Self::Want(names)
            }
            ROUND_TAG => Self::Round(read_node(&mut reader)?, Round::new(reader.read()?)),
            HOLDS_TAG => {
                let (first, held) = held(&mut reader)?;
                Self::Holds(first, held)
            }
            MORE_TAG => {
                let (first, held) = held(&mut reader)?;
                Self::More(first, held)
            }
            ALL_TAG => Self::All(Round::new(reader.read()?)),
            SECTION_TAG => Self::Section(Section::unpack(reader.bytes()?)?),
            LEAN_TAG => Self::Lean(Box::new(Lean::decode(&mut reader)?)),
            PARCEL_TAG => Self::Parcel(Parcel::unpack(reader.bytes()?.to_vec())?),
            NEED_TAG => Self::Need(Carried::new(reader.read()?, Digest::new(reader.read()?))),
            STATE_TAG => Self::State(Box::new(Stated::decode(&mut reader)?)),
            PART_TAG => {
                let height = Height::new(reader.read()?);
                let part = match reader.read::<u8>()? {
                    OF_MANIFEST => Part::Manifest,
                    OF_CHUNK => Part::Chunk(reader.read()?),
                    OF_KEYS => Part::Keys(Path::decode(&mut reader)?, Tips::decode(&mut reader)?),
                    _ => return Err(DecodeError::Invalid),
                };
                Self::Part(height, part)
            }
            MANIFEST_TAG => {
                let height = Height::new(reader.read()?);
                Self::Manifest(height, Manifest::decode(&mut reader)?)
            }
            CHUNK_TAG => {
                let height = Height::new(reader.read()?);
                Self::Chunk(height, reader.read()?, reader.bytes()?.to_vec())
            }
            PORTIONS_TAG => {
                let height = Height::new(reader.read()?);
                let way = Path::decode(&mut reader)?;
                let count = read_count(&mut reader)?;
                let portions = (0..count).map(|_| Portion::decode(&mut reader));
                Self::Portions(height, way, portions.collect::<Result<_, _>>()?)
            }
            SITS_TAG => Self::Sits(Epoch::new(reader.read()?)),
            ASKS_TAG => Self::Asks(Epoch::new(reader.read()?), Nonce::new(reader.read()?)),
            STAYS_TAG => Self::Stays(Box::new(Stay::decode(&mut reader)?)),
            POST_TAG => {
                let order = reader.bytes()?;
                if order.len() > Parcel::LIMIT {
                    return Err(DecodeError::Invalid);
                }
                Self::Post(order.to_vec())
            }
            TALK_TAG => Self::Talk(Talk::decode(&mut reader)?),
            SUCCEEDED_TAG => Self::Succeeded(Box::new(Succession::decode(&mut reader)?)),
            AWAITS_TAG => Self::Awaits,
            _ => return Err(DecodeError::Invalid),
        };
        reader.finish()?;
        Ok(message)
    }
}

/// How many items follow in `reader`, a burst at most.
fn burst(reader: &mut Reader<'_>) -> Result<usize, DecodeError> {
    counted(reader, BURST)
}

/// How many items follow in `reader`, `most` at most.
fn counted(reader: &mut Reader<'_>, most: usize) -> Result<usize, DecodeError> {
    usize::try_from(read_count(reader)?)
        .ok()
        .filter(|count| most.ge(count))
        .ok_or(DecodeError::Invalid)
}

/// Writes the first round whose blocks are kept, then how far each
/// author's are held: the count of authors,
/// then each with its round.
fn put_held(out: &mut dyn Write, first: Round, held: &Held) -> io::Result<()> {
    out.write_all(&first.get().to_le_bytes())?;
    put_count(out, held.len())?;
    held.iter().try_for_each(|(author, round)| {
        put_node(out, *author)?;
        out.write_all(&round.get().to_le_bytes())
    })
}

/// Reads the first round whose blocks are kept, and how far each
/// author's are held: the authors in order,
/// each once.
fn held(reader: &mut Reader<'_>) -> Result<(Round, Held), DecodeError> {
    let first = Round::new(reader.read()?);
    let mut held = Held::new();
    for _ in 0..counted(reader, AUTHORS)? {
        let author = read_node(reader)?;
        if held
            .last_key_value()
            .is_some_and(|(last, _)| author.le(last))
        {
            return Err(DecodeError::Invalid);
        }
        let _new = held.insert(author, Round::new(reader.read()?));
    }
    Ok((first, held))
}

/// What a step leaves a member to ask the others for, each with the
/// member to ask if it is one.
///
/// The blocks it lacks, `wanted` of them ([`Step::wanted`]), it asks any
/// member for, by name. Of a member
/// whose block claims what it cannot check, it asks the blocks of the
/// round that would show it, all that member holds: nothing names them.
/// The parcel a block names and did not come with it asks of the
/// block's author.
///
/// A step says so each time, answered or not: the member asks again no
/// sooner than an answer could have come.
#[must_use]
pub fn asks(
    step: &Step,
    wanted: impl IntoIterator<Item = BlockId>,
) -> Vec<(Option<NodeId>, Message)> {
    let rounds = step.unshown().iter();
    let parcels = step.lacking().iter();
    Message::wants(wanted)
        .into_iter()
        .map(|want| (None, want))
        .chain(rounds.map(|(claimer, round)| (Some(*claimer), Message::All(*round))))
        .chain(parcels.map(|(author, named)| (Some(*author), Message::Need(*named))))
        .collect()
}

/// What a member sends of what it holds, before it is looked up: of old
/// blocks a member's consensus holds not all ([`Core::bare`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reply {
    /// The blocks of these names, at least one, in this order.
    Blocks(Vec<BlockId>),
    /// A parcel.
    Parcel(Parcel),
}

impl Reply {
    /// Those of the blocks `names`, the first of them first, that go with one
    /// message ([`Burst`]), if any.
    fn first<'b>(blocks: impl IntoIterator<Item = (BlockId, &'b Vertex)>) -> Option<Self> {
        let mut burst = Burst::default();
        let blocks = blocks.into_iter();
        let first = blocks.take_while(|(_, block)| burst.takes(block));
        Self::blocks(first.map(|(name, _)| name).collect())
    }

    /// The blocks `names`, if any.
    fn blocks(names: Vec<BlockId>) -> Option<Self> {
        (!names.is_empty()).then_some(Self::Blocks(names))
    }

    /// The blocks without the last, if that is `name`, which `core`'s
    /// member made: it goes after them, and names the sections it sent
    /// before.
    pub(super) fn lean(self, core: &Core, name: BlockId) -> (Option<Self>, Option<Message>) {
        let last = core.block(name).map(Lean::of);
        match (self, last) {
            (Self::Blocks(mut names), Some(lean)) if names.last() == Some(&name) => {
                let _last = names.pop();
                (Self::blocks(names), Some(Message::Lean(Box::new(lean))))
            }
            (whole, _) => (Some(whole), None),
        }
    }

    /// The message it makes, with the blocks as `core` holds them, or
    /// else as `written` has them: without those neither has, and `None`
    /// if that is all of them.
    ///
    /// # Errors
    ///
    /// As `written`.
    pub fn message<E>(
        self,
        core: &Core,
        written: impl Fn(BlockId) -> Result<Option<Block>, E>,
    ) -> Result<Option<Message>, E> {
        let names = match self {
            Self::Parcel(parcel) => return Ok(Some(Message::Parcel(parcel))),
            Self::Blocks(names) => names,
        };
        let mut blocks = Vec::with_capacity(names.len());
        for name in names {
            let held = core.block(name).cloned();
            blocks.extend(held.map_or_else(|| written(name), |block| Ok(Some(block)))?);
        }
        Ok((!blocks.is_empty()).then_some(Message::Blocks(blocks)))
    }
}

/// What `core`'s member answers one that sent it `asked`: the blocks
/// asked for that it holds, if any, or the parcel.
///
/// Blocks and parcels ask for nothing, and what one that says how far it holds
/// blocks is sent depends on what it was shown ([`Reach::answers`]). The
/// parts of a state its node holds, not the consensus.
#[must_use]
pub fn answer(core: &Core, asked: &Message) -> Option<Reply> {
    match asked {
        Message::Need(named) => core.parcel(*named).cloned().map(Reply::Parcel),
        Message::Blocks(_)
        | Message::Section(_)
        | Message::Lean(_)
        | Message::Holds(..)
        | Message::More(..)
        | Message::Parcel(_)
        | Message::State(..)
        | Message::Part(..)
        | Message::Manifest(..)
        | Message::Chunk(..)
        | Message::Portions(..)
        | Message::Sits(_)
        | Message::Asks(..)
        | Message::Stays(_)
        | Message::Post(_)
        | Message::Talk(_)
        | Message::Succeeded(_)
        | Message::Awaits => None,
        Message::Want(names) => {
            let held = names.iter().map(|name| Some((*name, core.vertex(*name)?)));
            Reply::first(held.flatten())
        }
        Message::Round(author, round) => Reply::first(core.made(*author, *round)),
        Message::All(round) => Reply::first(core.of(*round)),
    }
}

/// What a message brings of the DAG: a member takes in all that came at
/// once before it does anything about it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Supply {
    /// Blocks, those before others first.
    Blocks(Vec<Block>),
    /// A section of a block to come.
    Section(Section),
    /// A block whose sections came before.
    Lean(Box<Lean>),
    /// A parcel a block names.
    Parcel(Parcel),
}

/// Who holds the blocks that those brought refer to: whoever sent a block
/// holds what it refers to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Holders(BTreeMap<BlockId, NodeId>);

impl Holders {
    /// Notes that `sender` sent `block`.
    pub(super) fn note(&mut self, sender: NodeId, block: &Vertex) {
        for cited in block.cited() {
            let _first = self.0.entry(cited.id()).or_insert(sender);
        }
    }

    /// The member that holds the block `name`, if one is known to.
    pub(super) fn of(&self, name: BlockId) -> Option<NodeId> {
        self.0.get(&name).copied()
    }
}

/// The blocks a member asked each of the others for since its last beat.
///
/// Every block that comes and waits for others names them, and one far
/// behind is sent many that wait for the same: were it to ask for them
/// each time, it would be sent each many times over, and take longer to
/// catch up the further behind it is. It asks a member for a block once
/// a beat, and each member for it: the first asked may be faulty.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Asked(BTreeSet<(NodeId, BlockId)>);

impl Asked {
    /// The messages that ask `whom` for the blocks of `names` it was
    /// not asked for since the last beat.
    pub(super) fn of(&mut self, whom: NodeId, names: &BTreeSet<BlockId>) -> Vec<Message> {
        let fresh = names.iter().copied();
        Message::wants(fresh.filter(|name| self.0.insert((whom, *name))))
    }

    /// A beat went by: what was asked for and has not come may be lost,
    /// and is asked for again.
    pub(super) fn beat(&mut self) {
        self.0.clear();
    }
}

/// How many times more a member asks for the blocks of a round it
/// lacks, after the first.
const AGAIN: u8 = 3;

/// The rounds a member was sent a block of and may lack the others'
/// blocks of: it asks their authors for those, rather than wait for
/// what was lost.
///
/// The one that waits tells a lost block from a late one. By its own
/// clock, the others of a round come about when the first does. But one
/// that stood still for a while finds all that came meanwhile at once, and
/// takes longer to take it in than any wait: an author's blocks come in
/// their order, so while they still come, one that did not is on its way.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Waits {
    /// When it asks for the blocks of each round, and how many times
    /// more after that.
    due: BTreeMap<Round, (Time, u8)>,
    /// The last round it was sent a block of.
    last: Option<Round>,
    /// The last round of each author that the author sent its block of.
    came: Held,
    /// The same, at the last beat.
    before: Held,
    /// The members whose own blocks came between the last two beats.
    flows: BTreeSet<NodeId>,
    /// How many beats on end it caught up while such blocks came.
    beats: u8,
    /// How far its DAG took blocks in at the beat before the last.
    stood: Option<Round>,
    /// The same, at the last beat.
    stands: Option<Round>,
    /// How many beats it was far behind while its DAG took more in.
    climbs: u32,
    /// How many beats it took the state that it starts again at for.
    took: u32,
}

/// How many beats on end a member that catches up lets others send what is
/// on its way before it asks for that all the same: a faulty one may let its
/// blocks come ever later, and hold up what refers to them.
const PATIENCE: u8 = 10;

/// How many beats a member far behind goes by the blocks it is sent alone, as
/// long as they bring it on: faulty members may send it those that the others
/// let go, a few at a time, and it would never be abreast.
///
/// One that took a state goes by them for as long as that took it, if that is
/// more. They are what the shard did meanwhile, and the larger the state, the
/// more there are; the next state would take it as long to look through.
const CLIMB: u32 = 60;

/// How many rounds on from those its DAG takes in a member far behind asks
/// for blocks by name: as many as a burst of one author's may bring.
const NEXT: u64 = 64;

impl Waits {
    /// Those of a member that starts again at a state it took for `took`
    /// beats: the blocks after it are to come.
    pub(super) fn leapt(took: u32) -> Self {
        Self {
            took,
            stood: Some(Round::FIRST),
            stands: Some(Round::FIRST),
            ..Self::default()
        }
    }

    /// Notes that `from` sent the block of `header`: if it is the first of a
    /// round after all those that came, the member asks at `due` for the
    /// blocks of the round it then lacks.
    pub fn heard(&mut self, from: NodeId, header: &BlockHeader, due: Time) {
        let round = header.round();
        if header.author() == from {
            raise(&mut self.came, from, round);
        }
        if self.last.is_none_or(|last| last.lt(&round)) {
            self.last = Some(round);
            let _none = self.due.insert(round, (due, AGAIN));
        }
    }

    /// The blocks that `core`'s member is to ask their authors for at `now`,
    /// by author and round: of each round due, those of the members it was
    /// sent none of. But not of one that sent some since it last asked, all of them of
    /// earlier rounds: that of the round is on its way.
    ///
    /// While it lacks some and has made no block of a later round, it
    /// asks again at `next`, a few times: after that what tells the
    /// others how far it holds blocks brings them
    /// ([`Message::holds`]).
    pub fn late(&mut self, core: &Core, now: Time, next: Time) -> Vec<(NodeId, Round)> {
        let mut asks = Vec::new();
        let mut again = Vec::new();
        self.beat(core);
        while let Some(first) = self.due.first_entry() {
            if now.lt(&first.get().0) {
                break;
            }
            let (round, (_, left)) = first.remove_entry();
            let absent: Vec<NodeId> = core.absent(round).collect();
            asks.extend(
                absent
                    .iter()
                    .filter(|author| !self.nears(**author, round))
                    .map(|author| (*author, round)),
            );
            if let Some(less) = left.checked_sub(1)
                && !absent.is_empty()
                && core.round().le(&round)
            {
                again.push((round, (next, less)));
            }
        }
        self.due.extend(again);
        asks
    }

    /// Notes whose blocks came since the last beat, and whether `core`'s
    /// member still catches up on them.
    fn beat(&mut self, core: &Core) {
        self.climbs = match (core.lags(), self.goes_on(core)) {
            (true, true) => self.climbs.saturating_add(1),
            (true, false) => self.climbs,
            (false, _) => 0,
        };
        self.stood = self.stands.replace(core.reach());
        let before = std::mem::replace(&mut self.before, self.came.clone());
        let flows = |(author, round): &(&NodeId, &Round)| {
            before.get(author).is_none_or(|then| then.lt(round))
        };
        self.flows = self
            .came
            .iter()
            .filter(flows)
            .map(|(author, _)| *author)
            .collect();
        self.beats = if core.catches_up() && !self.flows.is_empty() {
            self.beats.saturating_add(1)
        } else {
            0
        };
    }

    /// Whether the block `author` made in `round` is on its way: those it
    /// sends come, and are yet to come to that round.
    fn nears(&self, author: NodeId, round: Round) -> bool {
        self.flows.contains(&author) && self.came.get(&author).is_some_and(|last| last.lt(&round))
    }

    /// Whether `core`'s member takes in what came all at once and still
    /// comes, as after it stood still: it asks for nothing then that is on
    /// its way.
    pub(super) fn takes_in(&self, core: &Core) -> bool {
        core.catches_up() && !self.flows.is_empty() && self.beats.lt(&PATIENCE)
    }

    /// Whether the DAG of `core`'s member took more in since the beat before
    /// the last.
    fn goes_on(&self, core: &Core) -> bool {
        self.stood.is_some_and(|stood| stood.lt(&core.reach()))
    }

    /// Whether the blocks that `core`'s member is sent bring it on, so that
    /// it needs no state of the others.
    pub(super) fn is_brought_on(&self, core: &Core) -> bool {
        self.climbs.lt(&CLIMB.max(self.took)) && self.goes_on(core)
    }

    /// Whether the block `to`, which `core`'s member lacks, comes with the
    /// bursts it is sent while it is far behind: they still bring it on, or
    /// the block is further on than the next of them.
    ///
    /// The others say what they made last as well, and those blocks name the
    /// ones before them. To ask for these leads back from the last round one
    /// round a time, and keeps those that answer from sending the bursts.
    fn follows(&self, core: &Core, to: Cited) -> bool {
        let reach = core.reach();
        let next = reach.get().saturating_add(NEXT);
        core.lags() && (self.goes_on(core) || next.lt(&to.round().get()))
    }

    /// Those of the blocks `wanted` that `core`'s member is to ask for.
    pub(super) fn to_ask(&self, core: &Core, wanted: &BTreeSet<Cited>) -> BTreeSet<BlockId> {
        let takes_in = self.takes_in(core);
        let asked = wanted
            .iter()
            .filter(|to| !(takes_in && self.nears(to.author(), to.round())))
            .filter(|to| !self.follows(core, **to));
        asked.map(|to| to.id()).collect()
    }
}

/// How far a member's blocks are held, author by author: the round up to
/// which each author's are.
type Held = BTreeMap<NodeId, Round>;

/// What each of the others is known to hold: for each author, the round
/// up to which it holds the author's blocks.
///
/// A member holds all that a block it sends reaches, and each block
/// refers to its author's one before, so it holds each author's blocks
/// up to the last the block reaches. What it was shown it is taken to
/// hold for a while: when it says how far it holds blocks and they are
/// not among them, they are sent again ([`Reach::told`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reach {
    /// What the blocks each peer sent show it to hold.
    peers: BTreeMap<NodeId, Held>,
    /// What each peer was shown.
    shown: BTreeMap<NodeId, Held>,
    /// What each peer said it holds when it last said so, and what this
    /// member held then: what should have come by the time it says so
    /// again.
    said: BTreeMap<NodeId, Said>,
    /// What each block reaches, of those asked about.
    reached: BTreeMap<BlockId, Held>,
    /// The last block of the whole burst each peer sent last, until it
    /// is taken in: its author and its round.
    bursts: BTreeMap<NodeId, (NodeId, Round)>,
}

/// What a peer said it holds, what the member it told held then, and the
/// authors whose blocks it had lacked for a while.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Said {
    theirs: Held,
    mine: Held,
    lost: BTreeSet<NodeId>,
}

impl Said {
    /// The authors whose blocks `now` has no further than the peer said
    /// here, though the member it told held more then.
    ///
    /// Its author shows a block, and it may be on its way, or have come
    /// after the peer said so. Of an author whose blocks came to be held
    /// further, the rest is on its way: they come in their order.
    fn lost(&self, now: &Held) -> BTreeSet<NodeId> {
        let reached =
            |held: &Held, author: &NodeId| held.get(author).copied().unwrap_or(Round::FIRST);
        let stands = |(author, mine): &(&NodeId, &Round)| {
            let round = reached(now, author);
            round.lt(mine) && round.le(&reached(&self.theirs, author))
        };
        let lost = self.mine.iter().filter(stands);
        lost.map(|(author, _)| *author).collect()
    }
}

impl Reach {
    /// Notes that `peer` sent `block`: it holds the block and all that
    /// the block reaches, as far as `core` holds them.
    pub fn heard(&mut self, core: &Core, peer: NodeId, block: &Vertex) {
        let header = block.header();
        let held = self.peers.entry(peer).or_default();
        raise(held, header.author(), header.round());
        for name in block.cited().iter().map(|cited| cited.id()) {
            let reached = self.reached(core, name);
            let known = self.peers.entry(peer).or_default();
            for (author, round) in reached {
                raise(known, author, round);
            }
        }
    }

    /// Each peer, and the round to which it holds its own blocks, as
    /// far as it said so or sent them.
    pub fn said(&self) -> impl Iterator<Item = (NodeId, Round)> + '_ {
        self.peers
            .iter()
            .filter_map(|(peer, held)| held.get(peer).map(|round| (*peer, *round)))
    }

    /// Notes that `peer` sent `blocks` in one message: when they are a
    /// whole burst, there may be more.
    pub fn sent(&mut self, peer: NodeId, blocks: &[Block]) {
        let mut burst = Burst::default();
        let taken = blocks
            .iter()
            .take_while(|block| burst.takes(block.vertex()));
        if let Some(last) = taken.last().filter(|_| burst.is_full()) {
            let header = last.header();
            let _before = self.bursts.insert(peer, (header.author(), header.round()));
        }
    }

    /// The messages that ask for the next burst those members whose last
    /// one `core`'s member took in: each once.
    ///
    /// Blocks wait for those they refer to, which other members send, so
    /// a burst may be taken in only once another came. One that is not,
    /// as when some of it was lost, asks for nothing: what the member
    /// says it holds, now and then, brings what it lacks
    /// ([`Reach::told`]).
    pub fn onward(&mut self, core: &Core) -> Vec<(NodeId, Message)> {
        if self.bursts.is_empty() {
            return Vec::new();
        }
        let held = core.holds();
        let takes = |(author, round): &(NodeId, Round)| {
            held.get(author).is_some_and(|reached| round.le(reached))
        };
        let came: BTreeSet<NodeId> = self
            .bursts
            .iter()
            .filter(|(_, last)| takes(last))
            .map(|(peer, _)| *peer)
            .collect();
        self.bursts.retain(|peer, _| !came.contains(peer));
        came.into_iter()
            .map(|peer| (peer, Message::More(core.first_kept(), held.clone())))
            .collect()
    }

    /// What `core`'s member answers `peer`, which sent it `asked`: what
    /// it missed, to one that says how far it holds blocks
    /// ([`Reach::told`]) or asks for more, and else the blocks asked for
    /// ([`answer`]).
    pub fn answers(&mut self, core: &Core, peer: NodeId, asked: &Message) -> Option<Reply> {
        if let Message::Holds(first, held) = asked {
            self.told(core, peer, (*first, held))
        } else if let Message::More(first, held) = asked {
            self.more(core, peer, (*first, held))
        } else {
            answer(core, asked)
        }
    }

    /// Notes that `peer` keeps the blocks of the round `first` and those
    /// after, and holds each author's as far as `held` has it, and returns
    /// what `core`'s member sends it: the earliest of the blocks beyond
    /// that are lost, a burst at most.
    ///
    /// Those are the blocks the member held when `peer` last said so, of
    /// the authors whose blocks `peer` holds no further now.
    /// Each member sends its own, and those of members that stopped that
    /// fall to it, so that no two send the same. An author whose blocks are lost the next time too sends
    /// them not, or not to `peer`: then all the others do.
    pub fn told(
        &mut self,
        core: &Core,
        peer: NodeId,
        (first, held): (Round, &Held),
    ) -> Option<Reply> {
        let before = self.said.remove(&peer).unwrap_or_default();
        let lost = before.lost(held);
        let charge = charge(core, peer);
        let reply = self.beyond(core, (peer, first, held), |author, round| {
            let known = before.mine.get(&author);
            lost.contains(&author)
                && known.is_some_and(|reached| round.le(reached))
                && (charge.contains(&author) || before.lost.contains(&author))
        });
        let says = Said {
            theirs: held.clone(),
            mine: core.holds(),
            lost,
        };
        let _before = self.said.insert(peer, says);
        reply
    }

    /// The next burst for `peer`, which took one in, keeps the blocks of
    /// the round `first` and those after, and holds each author's as far
    /// as `held` has it: of the blocks that fall to the member to send
    /// ([`charge`]).
    fn more(&mut self, core: &Core, peer: NodeId, (first, held): (Round, &Held)) -> Option<Reply> {
        let charge = charge(core, peer);
        self.beyond(core, (peer, first, held), |author, _| {
            charge.contains(&author)
        })
    }

    /// The blocks of `core` beyond what `peer` holds that `goes` picks by
    /// their author and round, the earliest first, a burst at most: `peer`
    /// is shown them.
    ///
    /// Of the rounds before `first` it is sent none: it takes no block of
    /// them in, so that it would be sent the same ones each time it says
    /// how far it holds blocks, and never those it waits for. A member that
    /// stopped long ago leaves such blocks: one that did not start again
    /// since may hold them yet, and one that did holds none.
    fn beyond(
        &mut self,
        core: &Core,
        (peer, first, held): (NodeId, Round, &Held),
        goes: impl Fn(NodeId, Round) -> bool,
    ) -> Option<Reply> {
        // What it says stands for what its blocks showed: after a
        // loss of power it holds less than it sent.
        let under = first.before().unwrap_or(Round::FIRST);
        let mut known = held.clone();
        for author in core.members() {
            raise(&mut known, author, under);
        }
        let _before = self.peers.insert(peer, known.clone());
        let from = |author: NodeId| known.get(&author).copied().unwrap_or(under);
        let lowest = core.holds().into_keys().map(from).min()?;
        let shown = self.shown.entry(peer).or_default();
        let mut names = Vec::new();
        let lacking = core.since(lowest).filter(|(_, block)| {
            let (author, round) = (block.header().author(), block.header().round());
            round.gt(&from(author)) && goes(author, round)
        });
        let mut burst = Burst::default();
        for (name, block) in lacking.take_while(|(_, block)| burst.takes(block)) {
            raise(shown, block.header().author(), block.header().round());
            names.push(name);
        }
        Reply::blocks(names)
    }

    /// The message that shows `peer` the block `name` of `core`, its
    /// member's own: the block, after those the member made before it
    /// that `peer` is not known to hold, the earliest first. `None` when
    /// `core` does not hold the block, or `peer` is known to hold it.
    ///
    /// The others' blocks it reaches do not come: their authors show
    /// them. One that is late is late to every member, most of all those
    /// of a member that catches up, and to pass it on to one not known to
    /// hold it would bring it to each member from every other. `peer`
    /// asks for what it lacks. When the blocks are more than a burst, the
    /// message carries the earliest of them: the rest comes with the
    /// next.
    pub fn show(&mut self, core: &Core, peer: NodeId, name: BlockId) -> Option<Reply> {
        let node = core.node();
        let mut news = Vec::new();
        let held = |id| Some((id, core.vertex(id)?));
        let mut next = held(name);
        while let Some((id, block)) = next {
            let round = block.header().round();
            if self.reaches(peer, node, round) {
                break;
            }
            news.push((id, block));
            next = block
                .cited()
                .iter()
                .filter_map(|cited| held(cited.id()))
                .find(|(_, cited)| cited.header().author().eq(&node));
        }
        let sent = self.shown.entry(peer).or_default();
        let mut names = Vec::new();
        let mut burst = Burst::default();
        let news = news.into_iter().rev();
        for (id, block) in news.take_while(|(_, block)| burst.takes(block)) {
            raise(sent, node, block.header().round());
            names.push(id);
        }
        Reply::blocks(names)
    }

    /// What the block `name` reaches, itself too, as far as `core` holds
    /// the blocks.
    fn reached(&mut self, core: &Core, name: BlockId) -> Held {
        // The blocks it reaches that were not asked about yet, each
        // once, the earliest first: a block refers to earlier ones.
        let mut fresh: BTreeMap<(Round, BlockId), &Vertex> = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut open = vec![name];
        while let Some(next) = open.pop() {
            let new = core
                .vertex(next)
                .filter(|_| !self.reached.contains_key(&next))
                .filter(|_| seen.insert(next));
            if let Some(block) = new {
                let _none = fresh.insert((block.header().round(), next), block);
                open.extend(block.cited().iter().map(|cited| cited.id()));
            }
        }
        for ((round, id), block) in fresh {
            let mut held = Held::from([(block.header().author(), round)]);
            let below = block
                .cited()
                .iter()
                .map(|cited| cited.id())
                .filter_map(|to| self.reached.get(&to));
            for (author, reached) in below.flatten() {
                raise(&mut held, *author, *reached);
            }
            let _none = self.reached.insert(id, held);
        }
        self.reached.get(&name).cloned().unwrap_or_default()
    }

    /// Whether `peer` is known to hold `author`'s block of `round`, or
    /// was shown it.
    fn reaches(&self, peer: NodeId, author: NodeId, round: Round) -> bool {
        [&self.peers, &self.shown]
            .into_iter()
            .filter_map(|held| held.get(&peer)?.get(&author))
            .any(|reached| round.le(reached))
    }
}

/// The authors whose blocks `core`'s member is to send `peer`: itself,
/// and those that seem to have stopped ([`Core::silent`]) and have it
/// next after them, in turn, of the others that go on.
fn charge(core: &Core, peer: NodeId) -> BTreeSet<NodeId> {
    let silent = core.silent();
    let members: Vec<NodeId> = core.members().collect();
    let next = |author: &NodeId| {
        let after = members.iter().filter(|member| author.lt(member));
        after
            .chain(&members)
            .find(|member| peer.ne(member) && !silent.contains(member))
    };
    let own = core.node();
    let stopped = silent.iter().filter(|author| next(author) == Some(&own));
    stopped.copied().chain([own]).collect()
}

/// Notes in `held` that `author`'s blocks are held up to `round`, if
/// they were not held further.
fn raise(held: &mut Held, author: NodeId, round: Round) {
    let reached = held.entry(author).or_insert(round);
    *reached = round.max(*reached);
}

mod burst;
mod overdue;
mod stash;
mod staying;
mod transfer;

pub use self::burst::BURST;
use self::burst::Burst;
pub(super) use self::overdue::{Arrivals, Lack, Overdue};
pub(in crate::dag) use self::stash::Stash;
pub use self::staying::CHECKED_FOR;
pub(in crate::dag) use self::staying::Staying;
pub use self::transfer::Stated;
pub(in crate::dag) use self::transfer::{Namer, Taken, Transfer};

#[cfg(test)]
mod tests;
