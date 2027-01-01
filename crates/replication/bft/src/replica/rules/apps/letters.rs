//! Messages between apps whose keys lie on different shards.
//!
//! No shard takes a node's word for what another one did, so what crosses
//! is proofs, each certified by the committee of the shard it speaks for:
//!
//! 1. The shard whose app sent a message keeps it in its outbox, with a
//!    leaf of its own in the attested state. A proof of that leaf is what
//!    the shard of the keys the message is for takes it on.
//! 2. That shard runs the call the message makes, once, and keeps what it
//!    came to, with a leaf of its own too, until an hour after the message
//!    may be delivered no longer. A proof of that leaf is what the first
//!    shard takes the reply on, and hands it to the app. A call that reaches
//!    keys or vertices of other shards too, its members run across them
//!    ([`handlers`](super::handlers)).
//!
//! Anyone may carry the proofs, as often as they like: the members of the
//! first shard's committee take turns, so that one that does not is
//! covered by the others. A message brought again changes nothing, as what
//! it came to stands. Once that is forgotten, the shard's record of the
//! messages it took still tells a message that comes too late from one it
//! took ([`Unanswered::Unknown`]), so none runs twice
//! (`specs/letters/letters.qnt`).
//!
//! What a message came to stays with the shard that took it. So a span of
//! keys changes hands only once the shard forgot every message for a key
//! there, and takes none for it while it does: the shard it goes to would
//! run one again.

use std::collections::BTreeSet;
use std::io;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_cow::{Lasting, Lasts};
use oleaph_crypto::{Signature, Word};
use oleaph_shard::{Applied, Shard};
use oleaph_storage::{
    Abort, Call, Deadline, Delivery, FieldedState, Given, MessageId, OutcallId, Outcalled, Outcome,
    Replied, Sent, Span, Unanswered, Version,
};

use super::answers::whole;
use super::words::{self, Heard};
use super::{Sitting, Turn};
use crate::replica::certified::Certified;
use crate::replica::pieces::{Handed, Piece};
use crate::replica::rules::Disallowed;
use crate::replica::rules::grounds;
use crate::replica::terms::{Taking, Terms};
use crate::wire::{put_count, read_count};

/// How long after a message may be delivered no longer the shard keeps what
/// it came to: an hour.
const KEEPS: Duration = Duration::from_secs(3_600);

/// How many messages, or replies, one proof brings at most.
pub(crate) const MOST: usize = 64;

/// A proof from one shard that another takes something of its apps on: of
/// one state, whose certificate is most of it, for several of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Carried {
    /// That apps of the shard sent these messages.
    Sent(BTreeSet<OutcallId>, Certified),
    /// What these messages, sent to apps of the shard, came to.
    Taken(BTreeSet<MessageId>, Certified),
    /// That an app there [gave](Given) these words, or took them back.
    Words(Vec<Word>, Certified),
    /// The same of an app of the shard itself, whose keys say so.
    Own(Vec<Word>),
    /// That the key of this word says with this signature that it speaks no more.
    Farewell(Box<Word>, Signature),
}

/// What tells a shard what became of an app's word that a key speaks for
/// someone: whoever brings it may be anyone, as the shard checks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hearsay(Carried);

impl Hearsay {
    /// What the app that `word` is of says of it, as `certified` proves, which a
    /// [member](crate::dag::Replica::said) of its shard made of it.
    #[must_use]
    pub fn proven(word: Word, certified: Certified) -> Self {
        Self(Carried::Words(vec![word], certified))
    }

    /// What the app says of `word` that is on the very shard which is told.
    #[must_use]
    pub fn own(word: Word) -> Self {
        Self(Carried::Own(vec![word]))
    }

    /// That `word` lets its key speak no more, as that key says itself with
    /// `signature`, of the word's [farewell](Word::farewell).
    #[must_use]
    pub fn farewell(word: Word, signature: Signature) -> Self {
        Self(Carried::Farewell(Box::new(word), signature))
    }

    /// Reads what [`Hearsay::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When `bytes` are of no word.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        match Carried::decode(bytes)? {
            told @ (Carried::Words(..) | Carried::Own(_) | Carried::Farewell(..)) => Ok(Self(told)),
            Carried::Sent(..) | Carried::Taken(..) => Err(DecodeError::Invalid),
        }
    }

    /// Its bytes, as [`Replica::carry`](crate::dag::Replica::carry) takes them.
    ///
    /// # Errors
    ///
    /// When a part of a proof is too long for its prefix.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        self.0.encode()
    }
}

/// The tag of [`Carried::Sent`].
const SENT: u8 = 0;
/// The tag of [`Carried::Taken`].
const TAKEN: u8 = 1;
/// The tag of [`Carried::Words`].
const WORDS: u8 = 2;
/// The tag of [`Carried::Own`].
const OWN: u8 = 3;
/// The tag of [`Carried::Farewell`].
const FAREWELL: u8 = 4;

impl Carried {
    /// Its bytes: `0 | count u32 | id*`, `1 | count u32 | id [20]*`, the
    /// ids in order, or `2 | count u32 | word*`, then the proof; or
    /// `3 | count u32 | word*`, or `4 | word | signature`.
    ///
    /// # Errors
    ///
    /// When a part of the proof is too long for its prefix.
    pub(crate) fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        let certified = match self {
            Self::Words(words, certified) => {
                out.push(WORDS);
                put_words(&mut out, words)?;
                certified
            }
            Self::Own(words) => {
                out.push(OWN);
                put_words(&mut out, words)?;
                return Ok(out);
            }
            Self::Farewell(word, signature) => {
                out.push(FAREWELL);
                word.encode(&mut out)?;
                signature.encode(&mut out)?;
                return Ok(out);
            }
            Self::Sent(ids, certified) => {
                out.push(SENT);
                put_count(&mut out, ids.len())?;
                for id in ids {
                    let (at, index) = id.parts();
                    out.extend_from_slice(&at.get().to_le_bytes());
                    out.extend_from_slice(&index.to_le_bytes());
                }
                certified
            }
            Self::Taken(ids, certified) => {
                out.push(TAKEN);
                put_count(&mut out, ids.len())?;
                for id in ids {
                    out.extend_from_slice(id.bytes());
                }
                certified
            }
        };
        certified.encode(&mut out)?;
        Ok(out)
    }

    /// Reads what [`Carried::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When `bytes` are nothing it writes, or are of more than [`MOST`].
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let carried = match reader.read::<u8>()? {
            SENT => {
                let ids = read_ids(&mut reader, |reader| {
                    let at = Version::new(reader.read()?);
                    Ok(OutcallId::new(at, reader.read()?))
                })?;
                Self::Sent(ids, Certified::decode(&mut reader)?)
            }
            TAKEN => {
                let ids = read_ids(&mut reader, |reader| Ok(MessageId::new(reader.read()?)))?;
                Self::Taken(ids, Certified::decode(&mut reader)?)
            }
            WORDS => {
                let words = read_words(&mut reader)?;
                Self::Words(words, Certified::decode(&mut reader)?)
            }
            OWN => Self::Own(read_words(&mut reader)?),
            FAREWELL => {
                let word = Box::new(Word::decode(&mut reader)?);
                Self::Farewell(word, Signature::decode(&mut reader)?)
            }
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(carried)
    }

    /// What it shows `here`, on `terms`, whose keys are `kv`, at `now`: in the
    /// order of the ids, or of the words.
    ///
    /// # Errors
    ///
    /// Why it shows nothing.
    pub(super) fn open(
        &self,
        (here, terms, kv): (&Shard, &Terms, &FieldedState),
        now: Deadline,
    ) -> Result<Vec<Shown>, Disallowed> {
        let certified = match self {
            Self::Sent(_, certified) | Self::Taken(_, certified) => certified,
            Self::Words(words, certified) => {
                return shown(words, &words::given_there(words, certified, (terms, now))?);
            }
            Self::Own(words) => return shown(words, &words::given_here(words, (here, kv))?),
            Self::Farewell(word, signature) => {
                let heard = Heard::farewell(word, signature)?;
                return Ok(vec![Shown::Farewell(word.clone(), heard)]);
            }
        };
        let unproved = || Disallowed::new("no peer's committee certified it");
        let Taking::Proven(peers) = terms.taking(here.space()) else {
            return Err(unproved());
        };
        let vouched = grounds::open(peers, certified).ok_or_else(unproved)?;
        let from = vouched.state().map_err(|_| unproved())?.shard();
        if from.space() != here.space() {
            return Err(Disallowed::new("it is from another space"));
        }
        let shown: Vec<Shown> = match self {
            Self::Words(..) | Self::Own(_) | Self::Farewell(..) => Vec::new(),
            Self::Sent(ids, _) => {
                let sent = ids.iter().filter_map(|id| {
                    let call = vouched.sent(*id).ok().flatten()?;
                    Some(Shown::Message(Incoming::of(*id, &call)?, Box::new(call)))
                });
                sent.collect()
            }
            Self::Taken(ids, _) => {
                let came = ids.iter().filter_map(|id| {
                    let came = vouched.taken(*id).ok().flatten()?;
                    Some(Shown::Reply(*id, came))
                });
                came.collect()
            }
        };
        if shown.is_empty() {
            return Err(Disallowed::new(match self {
                Self::Taken(..) => "no reply",
                Self::Sent(..) | Self::Words(..) | Self::Own(_) | Self::Farewell(..) => {
                    "no message"
                }
            }));
        }
        Ok(shown)
    }
}

/// What `given` says of each of `words`, in their order.
///
/// # Errors
///
/// When it says nothing of any.
fn shown(words: &[Word], given: &[Option<Given>]) -> Result<Vec<Shown>, Disallowed> {
    let shown = words.iter().zip(given).filter_map(|(word, given)| {
        let heard = Heard::new(word, (*given)?);
        Some(Shown::Word(Box::new(word.clone()), heard))
    });
    let shown: Vec<Shown> = shown.collect();
    if shown.is_empty() {
        return Err(Disallowed::new("no app gave such a word"));
    }
    Ok(shown)
}

/// Writes the count of `words`, `u32`, and then each.
fn put_words(out: &mut Vec<u8>, words: &[Word]) -> io::Result<()> {
    put_count(out, words.len())?;
    words.iter().try_for_each(|word| word.encode(out))
}

/// Reads what [`put_words`] wrote, if it is of at most [`MOST`].
fn read_words(reader: &mut Reader<'_>) -> Result<Vec<Word>, DecodeError> {
    let count = usize::try_from(read_count(reader)?).map_err(|_| DecodeError::Invalid)?;
    if count > MOST {
        return Err(DecodeError::Invalid);
    }
    (0..count).map(|_| Word::decode(reader)).collect()
}

/// Reads a count, `u32`, of at most [`MOST`], and as many ids, each larger
/// than the one before, as `read` reads one.
fn read_ids<T: Ord>(
    reader: &mut Reader<'_>,
    read: impl Fn(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<BTreeSet<T>, DecodeError> {
    let count = read_count(reader)?;
    if usize::try_from(count).map_or(true, |count| count > MOST) {
        return Err(DecodeError::Invalid);
    }
    let mut ids = BTreeSet::new();
    for _ in 0..count {
        let id = read(reader)?;
        if ids.last().is_some_and(|last| *last >= id) {
            return Err(DecodeError::Invalid);
        }
        let _new = ids.insert(id);
    }
    Ok(ids)
}

/// Something a proof from another shard shows.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Shown {
    /// A message an app there sent, and the call it makes.
    Message(Incoming, Box<Call>),
    /// What this message, sent to an app there, came to.
    Reply(MessageId, Outcalled),
    /// What became of an app's word on whom a key speaks for.
    Word(Box<Word>, Heard),
    /// That a word lets its key speak no more, as the key says.
    Farewell(Box<Word>, Heard),
}

/// A message an app sent to keys of another shard, for a member to carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Letter {
    id: OutcallId,
    message: MessageId,
    home: Vec<u8>,
    turn: Turn,
}

impl Letter {
    /// How many one proof shows at most.
    pub const MOST: usize = MOST;

    /// The outcall it is.
    #[must_use]
    pub const fn id(&self) -> OutcallId {
        self.id
    }

    /// The message it is.
    #[must_use]
    pub const fn message(&self) -> MessageId {
        self.message
    }

    /// The first key it is for: where to carry it.
    #[must_use]
    pub fn home(&self) -> &[u8] {
        &self.home
    }

    /// When the member is to carry it.
    #[must_use]
    pub const fn turn(&self) -> Turn {
        self.turn
    }
}

/// Whether `call`, which a message makes, is for another shard than `here`,
/// which proofs may bring it to, on `terms`.
pub(super) fn is_away(call: &Call, (here, terms): (&Shard, &Terms)) -> bool {
    let proven = matches!(terms.taking(here.space()), Taking::Proven(_));
    proven && !here.keys().contains(&call.home())
}

/// The outcall that message `id` was sent as, if an app of `kv` sent it and
/// awaits the reply.
pub(super) fn awaiting(kv: &FieldedState, id: MessageId) -> Option<OutcallId> {
    let mut outbox = kv.outbox();
    let sent = outbox.find(|(_, sent)| delivers(sent).is_some_and(|delivery| delivery.id() == id));
    sent.map(|(sent, _)| sent)
}

/// How the message `sent` is delivered, if it is one.
fn delivers(sent: &Sent) -> Option<Delivery> {
    Call::delivered(sent)?.delivery()
}

/// The messages the apps of `kv` sent from `here`, on `terms`, to keys of
/// other shards, for the member `sitting` to carry.
pub(super) fn letters(
    kv: &FieldedState,
    on: (&Shard, &Terms),
    sitting: Sitting<'_>,
) -> Vec<Letter> {
    let sent = kv.outbox().filter_map(|(id, sent)| {
        let call = Call::delivered(sent)?;
        let turn = Turn::alone(sitting.place(run(id))?);
        is_away(&call, on).then_some(Letter {
            id,
            message: call.delivery()?.id(),
            home: call.home(),
            turn,
        })
    });
    sent.collect()
}

/// Which run of messages the one sent as `id` is of: messages sent soon
/// after one another are of one, for one member to bring together.
fn run(id: OutcallId) -> u64 {
    /// How many versions of the shard the messages of one run come from.
    const RUN: u64 = 64;
    let (at, _) = id.parts();
    at.get().checked_div(RUN).unwrap_or_default()
}

/// Why something a proof from another shard shows brings a shard nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Unbrought {
    /// It is a message for keys the shard does not hold: whoever brings it is
    /// to look for the shard that does.
    #[error("it is for another shard")]
    Astray,
    /// The shard's rules do not allow it.
    #[error(transparent)]
    Disallowed(#[from] Disallowed),
}

impl Unbrought {
    /// What the shard tells of it once a height held the proof.
    pub(crate) fn told(self) -> Disallowed {
        match self {
            Self::Astray => Disallowed::new(self),
            Self::Disallowed(disallowed) => disallowed,
        }
    }
}

/// What a proof brought a shard.
#[derive(Debug)]
pub(crate) enum Brought {
    /// A message sent as this outcall, which makes this call.
    Message(OutcallId, Box<Call>),
    /// A message it had before.
    Known,
    /// The reply to a message, for the app that sent it.
    Reply(Outcalled),
    /// What became of an app's word, for the shard to keep.
    Word(Heard),
}

/// A message from another shard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Incoming {
    /// The outcall it was sent as.
    sent: OutcallId,
    delivery: Delivery,
    /// The first key it is for.
    home: Vec<u8>,
}

impl Incoming {
    /// The message sent as `sent` that `call` delivers, if it delivers one.
    pub(crate) fn of(sent: OutcallId, call: &Call) -> Option<Self> {
        Some(Self {
            sent,
            delivery: call.delivery()?,
            home: call.home(),
        })
    }

    /// How it is delivered.
    pub(super) const fn delivery(&self) -> Delivery {
        self.delivery
    }

    /// Which message it is.
    pub(crate) const fn message(&self) -> MessageId {
        self.delivery.id()
    }
}

/// What a message from another shard came to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Came {
    until: Deadline,
    /// The first key the message was for.
    home: Vec<u8>,
    to: Outcalled,
    handed: Handed,
}

impl Came {
    /// The content of its leaf, and its chunk in a checkpoint.
    fn content(&self) -> Vec<u8> {
        whole(&self.to)
    }
}

impl Lasts for Came {
    fn until(&self) -> u64 {
        self.until.nanos()
    }
}

/// What the messages from other shards came to on this one: a copy of the
/// ledger shares it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Letters(Lasting<MessageId, Came>);

impl Letters {
    /// None.
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Keeps what the messages of `other` came to too.
    pub(super) fn join(&mut self, other: &Self) {
        let theirs = other.0.iter();
        self.0.extend(theirs.map(|(id, came)| (id, came.clone())));
    }

    /// Forgets what the messages came to that is kept no longer at `now`,
    /// and tells which.
    pub(super) fn advance(&mut self, now: Deadline) -> Vec<MessageId> {
        let mut forgotten = Vec::new();
        let passed = |until| Deadline::from_nanos(until).has_passed(now);
        self.0.forget(passed, |id| forgotten.push(id));
        forgotten
    }

    /// What `shown` brings `here`, whose keys are `kv`.
    ///
    /// # Errors
    ///
    /// Why it brings nothing.
    pub(super) fn read(
        &self,
        shown: Shown,
        (here, kv): (&Shard, &FieldedState),
    ) -> Result<Brought, Unbrought> {
        match shown {
            Shown::Message(incoming, call) => {
                if self.0.get(&incoming.message()).is_some() {
                    Ok(Brought::Known)
                } else if !here.keys().contains(&incoming.home) {
                    Err(Unbrought::Astray)
                } else if kv.shuts(&incoming.home).is_some() {
                    Err(Disallowed::new("its keys are changing hands").into())
                } else {
                    Ok(Brought::Message(incoming.sent, call))
                }
            }
            Shown::Reply(id, came) => {
                let sent = kv.awaited(came.id()).and_then(delivers);
                if sent.is_some_and(|delivery| delivery.id() == id) {
                    Ok(Brought::Reply(came))
                } else {
                    Err(Disallowed::new("no app awaits the reply").into())
                }
            }
            // Those are for the words the shard keeps.
            Shown::Word(_, heard) | Shown::Farewell(_, heard) => Ok(Brought::Word(heard)),
        }
    }

    /// Whether it keeps what a message for a key of `span` came to, which
    /// nothing carries to another shard: that one would run it again.
    pub(super) fn is_for(&self, span: &Span) -> bool {
        self.0.iter().any(|(_, came)| span.contains(&came.home))
    }

    /// Keeps what `incoming` came to at `now`, as `applied` says. Whether it
    /// came to anything: one that met a prepared transaction's keys is to be
    /// brought again.
    pub(super) fn keep(&mut self, incoming: Incoming, applied: Applied, now: Deadline) -> bool {
        let Some(reply) = replied(applied) else {
            return false;
        };
        let message = incoming.message();
        let from = incoming.delivery.until().max(now);
        let came = Came {
            until: from.after(KEEPS),
            home: incoming.home,
            to: Outcalled::replied(incoming.sent, reply),
            handed: Handed::default(),
        };
        self.0.insert(&message, came);
        true
    }

    /// The content of the leaf of what message `id` came to.
    pub(super) fn content(&self, id: MessageId) -> Option<Vec<u8>> {
        self.0.get(&id).map(Came::content)
    }

    /// The content of each leaf, with its message.
    pub(super) fn contents(&self) -> impl Iterator<Item = (MessageId, Vec<u8>)> + '_ {
        self.0.iter().map(|(id, came)| (id, came.content()))
    }

    /// Writes `count u32 | (id [20] | until u64 | home)*`, each home length
    /// prefixed. What each came to goes apart, a chunk each.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts, or a home is that long.
    pub(super) fn cut(&mut self, out: &mut Vec<u8>) -> io::Result<Vec<Piece>> {
        put_count(out, self.0.len())?;
        for (id, came) in self.0.iter() {
            out.extend_from_slice(id.bytes());
            out.extend_from_slice(&came.until.nanos().to_le_bytes());
            put_bytes(out, &came.home)?;
        }
        let hand = |came: &mut Came| {
            let mut handed = came.handed;
            let piece = handed.cut(|| came.content());
            came.handed = handed;
            piece
        };
        let ids: Vec<MessageId> = self.0.iter().map(|(id, _)| id).collect();
        let pieces = ids.iter().filter_map(|id| self.0.change(id, hand));
        Ok(pieces.collect())
    }

    /// Reads what [`Letters::cut`] wrote off `reader`, taking what each
    /// came to from `chunks` in turn.
    ///
    /// # Errors
    ///
    /// When a chunk is missing, or they are not as [`Letters::cut`] puts
    /// them.
    pub(super) fn decode<'c>(
        reader: &mut Reader<'_>,
        chunks: &mut impl Iterator<Item = &'c [u8]>,
    ) -> Result<Self, DecodeError> {
        let mut letters = Self::new();
        let mut last: Option<MessageId> = None;
        for _ in 0..read_count(reader)? {
            let id = MessageId::new(reader.read()?);
            let until = Deadline::from_nanos(reader.read()?);
            let home = reader.bytes()?.to_vec();
            if last.replace(id).is_some_and(|last| last >= id) {
                return Err(DecodeError::Invalid);
            }
            let mut chunk = Reader::new(chunks.next().ok_or(DecodeError::Truncated)?);
            let to = Outcalled::decode(&mut chunk)?;
            chunk.finish()?;
            let came = Came {
                until,
                home,
                to,
                handed: Handed::default(),
            };
            letters.0.insert(&id, came);
        }
        Ok(letters)
    }
}

/// What a delivery that `applied` so tells its sender, or `None` when it
/// is to be made again: only a prepared transaction's keys give way with
/// time on the shard's own word.
pub(crate) fn replied(applied: Applied) -> Option<Replied> {
    match applied {
        Applied::Data(Outcome::Called { reply, .. }) => Some(Ok(reply)),
        Applied::Data(Outcome::Aborted(Abort::Held { .. } | Abort::Locked { .. })) => None,
        Applied::Data(Outcome::Aborted(abort)) => Some(Err(
            Unanswered::of_delivery(&abort).unwrap_or(Unanswered::Refused)
        )),
        Applied::Data(_) | Applied::Split(_) | Applied::Misrouted(_) | Applied::Locked | _ => None,
    }
}

#[cfg(test)]
mod tests;
