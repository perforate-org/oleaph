//! An order as it travels, with what a member read of it.
//!
//! Every member reads each order twice: as it takes in the block that
//! carries it, to check the signatures off its replica's hold, and as it
//! applies the height that holds it. Nearly all it finds is the same both
//! times, as it follows from the bytes alone: the order, its ingresses' ids
//! and commands, and whether each was signed by the key it names last. So
//! that is kept with the bytes, and worked out once ([`Gist`]).
//!
//! What depends on when it is asked is not kept, so that every member
//! decides alike, whatever it read before: whether the shard still keeps
//! the chains an abridged order names by number
//! ([`Docket::read`] looks each up again), whether an ingress or a request
//! is in time and its chain lets its last key speak
//! ([`Gist::stands`], [`Asked::is_by_user`]), and which app is installed.

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use oleaph_codec::DecodeError;
use oleaph_crypto::{Principal, Trust};
use oleaph_levels::Level;
use oleaph_shard::Shard;
use oleaph_storage::{Call, Command, Deadline, Decide, Face, Script};
use oleaph_web::{Unproven, asks, stands};
use parking_lot::Mutex;

use super::callers::{Callers, Lent, Unknown};
use super::{Addressee, Forgery, Ingress, Order};
use crate::view::Time;

/// An order as it encodes, abridged or not, with what was read of it. A copy
/// shares both.
///
/// Two are the same when their bytes are.
#[derive(Clone)]
pub struct Docket(Arc<Inner>);

struct Inner {
    bytes: Vec<u8>,
    /// What was read of the bytes, with the chains they name by number, for
    /// as long as the numbers stand for these.
    read: Mutex<Option<(Lent, Arc<Gist>)>>,
}

/// What the members of a shard read a docket by, at one height.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Legend<'l> {
    callers: &'l Callers,
    level: Level,
}

impl<'l> Legend<'l> {
    /// The chains that `callers` keep by number, and the `level` by which the
    /// shard does commands.
    pub(crate) const fn new(callers: &'l Callers, level: Level) -> Self {
        Self { callers, level }
    }
}

/// Why nothing is read of a docket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Illegible {
    /// It names a caller by a number the shard does not keep.
    Unknown,
    /// It is no order.
    Garbled,
}

impl From<Unknown> for Illegible {
    fn from(Unknown: Unknown) -> Self {
        Self::Unknown
    }
}

impl From<DecodeError> for Illegible {
    fn from(_: DecodeError) -> Self {
        Self::Garbled
    }
}

impl Docket {
    /// That of `bytes`, not read yet.
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self::of(bytes, None)
    }

    /// That of the order of `gist`, whose bytes are `bytes`, as a block is to
    /// carry it: with a number in place of each chain that every member will
    /// know by it, as `callers` tell.
    pub(crate) fn abridged(gist: Gist, bytes: Vec<u8>, callers: &Callers) -> Self {
        let gist = Arc::new(gist);
        let short = gist.shortened(bytes.clone(), callers);
        // What is kept has to be what every other member will read.
        let back = callers.whole(&short).ok();
        match back.filter(|(whole, _)| **whole == *bytes) {
            Some((_, lent)) => Self::of(short, Some((lent, gist))),
            None => Self::of(bytes, Some((Lent::default(), gist))),
        }
    }

    /// That of `bytes`, of which `read` was read.
    fn of(bytes: Vec<u8>, read: Option<(Lent, Arc<Gist>)>) -> Self {
        Self(Arc::new(Inner {
            bytes,
            read: Mutex::new(read),
        }))
    }

    /// Its bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0.bytes
    }

    /// The same order, whose height is to have a random value: `Order::Ask`,
    /// and then its bytes.
    pub(crate) fn asking(self) -> Self {
        let bytes = [Order::Ask.encode().as_slice(), self.as_bytes()].concat();
        let read = self.0.read.lock().clone();
        Self::of(bytes, read)
    }

    /// The bytes of the order, without what asks for a random value beside it.
    fn order(&self) -> &[u8] {
        let bytes = self.as_bytes();
        let beside = Order::names_ask(bytes).then(|| bytes.get(1..)).flatten();
        beside.filter(|order| !order.is_empty()).unwrap_or(bytes)
    }

    /// What it says to a shard that reads it by `legend`.
    ///
    /// # Errors
    ///
    /// As [`Illegible`] says.
    pub(crate) fn read(&self, legend: Legend<'_>) -> Result<Arc<Gist>, Illegible> {
        let callers = legend.callers;
        if let Some((lent, gist)) = &*self.0.read.lock()
            && gist.level == legend.level
            && callers.lend(lent)
        {
            return Ok(Arc::clone(gist));
        }
        let (whole, lent) = callers.whole(self.order())?;
        let gist = Arc::new(Gist::of(Order::decode(&whole)?, legend.level));
        *self.0.read.lock() = Some((lent, Arc::clone(&gist)));
        Ok(gist)
    }

    /// The chains it was read to name by number.
    #[cfg(test)]
    pub(super) fn lent(&self) -> Option<Lent> {
        self.0.read.lock().as_ref().map(|(lent, _)| lent.clone())
    }

    /// Lets go of what was read of it: it applied.
    pub(crate) fn forget(&self) {
        *self.0.read.lock() = None;
    }
}

impl From<Vec<u8>> for Docket {
    fn from(bytes: Vec<u8>) -> Self {
        Self::new(bytes)
    }
}

impl From<&[u8]> for Docket {
    fn from(bytes: &[u8]) -> Self {
        Self::new(bytes.to_vec())
    }
}

impl fmt::Debug for Docket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Docket").field(&self.as_bytes()).finish()
    }
}

impl PartialEq for Docket {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.as_bytes() == other.as_bytes()
    }
}

impl Eq for Docket {}

impl PartialOrd for Docket {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Docket {
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_bytes().cmp(other.as_bytes())
    }
}

impl Hash for Docket {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_bytes().hash(state);
    }
}

/// What a docket says, whenever it is read: an order, with what follows from
/// it alone, each worked out once. It reads as the order.
#[derive(Debug)]
pub(crate) struct Gist {
    order: Order,
    /// The level by which the ingresses were read.
    level: Level,
    /// What each ingress asks, in order.
    asked: Vec<Asked>,
    /// Whom the last key of the order's chain signed it for.
    signed: OnceLock<Signed>,
}

impl Gist {
    /// What `order` says to a shard that does commands by `level`.
    pub(crate) fn of(order: Order, level: Level) -> Self {
        let asked = order.ingresses().map(|one| Asked::of(one, level)).collect();
        Self::new((order, level), asked)
    }

    /// As [`Gist::of`], where the ingresses ask `asked`, in order: unless they
    /// were read by another level before.
    pub(crate) fn known((order, level): (Order, Level), asked: Vec<Asked>) -> Self {
        if asked.iter().any(|one| one.level != level) {
            return Self::of(order, level);
        }
        Self::new((order, level), asked)
    }

    fn new((order, level): (Order, Level), asked: Vec<Asked>) -> Self {
        Self {
            order,
            level,
            asked,
            signed: OnceLock::new(),
        }
    }

    /// `bytes`, which are those of its order, with a number in place of each
    /// chain that every member will know by it, as `callers` tell.
    fn shortened(&self, bytes: Vec<u8>, callers: &Callers) -> Vec<u8> {
        let requests = self.asked.iter().filter_map(Asked::request);
        callers.abridged((&self.order, bytes), requests)
    }

    /// Whether `is` says so of any of the commands it brings.
    pub(super) fn runs_any(&self, is: impl Fn(&Command) -> bool) -> bool {
        self.asked.iter().any(|asked| asked.runs(&is))
    }

    /// Who the ingresses of the order are from, and the chain of keys they
    /// came with, as it encodes, if it carries any.
    pub(crate) fn speaker(&self) -> Option<(Principal, Vec<u8>)> {
        let first = self.order.ingresses().next()?;
        Some((first.sender(), self.order.keys()?))
    }

    /// A copy of the first of the commands the order brings that change the
    /// shard by their sender's word alone, with that sender, if it brings any.
    pub(crate) fn leading(&self) -> Option<(Principal, Command)> {
        let alone = matches!(self.order, Order::Command(_) | Order::Batch(_));
        let first = self.order.ingresses().next().filter(|_| alone)?;
        Some((first.sender(), self.asked.first()?.command()?))
    }

    /// The places in the order of the ingresses that carry a request of a
    /// user's to check ahead of the order's height: none of those that came
    /// with grounds, which are checked as they apply.
    pub(crate) fn requests(&self) -> impl Iterator<Item = usize> {
        let alone = matches!(self.order, Order::Command(_) | Order::Batch(_));
        let asked = self.asked.iter().enumerate().filter(move |_| alone);
        asked.filter_map(|(place, asked)| asked.request().map(|_| place))
    }

    /// Whether the ingress at `place` carries a request as
    /// [`Asked::foretells`] says.
    pub(crate) fn foretells(&self, place: usize, name: &str, when: (Deadline, &Trust)) -> bool {
        let asked = self.asked.get(place);
        asked.is_some_and(|asked| asked.foretells(name, when))
    }

    /// The ingresses of the order, each with what it asks, once they show
    /// they speak for their sender to `shard`, as `callers` tell who may keep
    /// it, in a block made at `time`, with `trust` to check a chain from a
    /// canister.
    ///
    /// # Errors
    ///
    /// The [`Forgery`] it is.
    pub(crate) fn spoken<'g>(
        &'g self,
        (shard, callers): (&Shard, &Callers),
        time: Time,
        trust: &Trust,
    ) -> Result<impl Iterator<Item = (&'g Ingress, &'g Asked)> + use<'g>, Forgery> {
        self.order.stands(time, trust)?;
        let whom = callers.addressees(shard);
        let signed = self.signed.get_or_init(|| Signed::of(&self.order, &whom));
        if signed.answers(&whom) {
            signed.stands()?;
        } else {
            Signed::of(&self.order, &whom).stands()?;
        }
        Ok(self.order.ingresses().zip(&self.asked))
    }
}

/// Whom the key that speaks for an order's caller signed it for.
#[derive(Debug, PartialEq, Eq)]
enum Signed {
    /// This one, or anyone, if it carries nothing that is signed.
    For(Option<Addressee>),
    /// None of these.
    Forged(Vec<Addressee>, Forgery),
}

impl Signed {
    /// Which of `whom` the key signed `order` for.
    fn of(order: &Order, whom: &[Addressee]) -> Self {
        if order.signed().is_none() {
            return Self::For(None);
        }
        let mut why = Forgery::Signature;
        for each in whom {
            match order.is_signed(each) {
                Ok(()) => return Self::For(Some(*each)),
                Err(forgery) => why = forgery,
            }
        }
        Self::Forged(whom.to_vec(), why)
    }

    /// Whether it says all there is to say of an order for one of `whom`.
    fn answers(&self, whom: &[Addressee]) -> bool {
        match self {
            Self::For(Some(one)) => whom.contains(one),
            Self::For(None) => true,
            Self::Forged(asked, _) => asked == whom,
        }
    }

    /// Whether it is signed for someone.
    const fn stands(&self) -> Result<(), Forgery> {
        match self {
            Self::For(_) => Ok(()),
            Self::Forged(_, forgery) => Err(*forgery),
        }
    }
}

impl Deref for Gist {
    type Target = Order;

    fn deref(&self) -> &Order {
        &self.order
    }
}

/// What an ingress asks of a shard of the key-value model: nothing, by default.
#[derive(Debug)]
pub(crate) struct Asked {
    /// The level by which the shard does commands.
    level: Level,
    /// Its command: none when it is not one.
    command: Option<Command>,
    /// Whether the request its call carries asks for that call of the
    /// space of this name, whose app meets the web so.
    by_user: OnceLock<(Box<str>, Face, Result<(), Unproven>)>,
}

impl Default for Asked {
    fn default() -> Self {
        Self {
            level: Level::FIRST,
            command: None,
            by_user: OnceLock::new(),
        }
    }
}

impl Asked {
    /// What `ingress` asks of a shard that does commands by `level`. A call that nothing tells from another gets a
    /// number made of the ingress's id, so that it runs the same before its
    /// turn and in it.
    pub(crate) fn of(ingress: &Ingress, level: Level) -> Self {
        let told_apart = |command| match command {
            Command::Call(call) => Command::Call(call.told_apart(ingress.id().start())),
            other @ (Command::Kv(_) | _) => other,
        };
        Self {
            level,
            command: Command::decode(level, ingress.command())
                .ok()
                .map(told_apart),
            by_user: OnceLock::new(),
        }
    }

    /// A copy of its command, if it is one.
    pub(crate) fn command(&self) -> Option<Command> {
        self.command.clone()
    }

    /// Whether its command, if it is one, is as `is` says.
    fn runs(&self, is: impl FnOnce(&Command) -> bool) -> bool {
        self.command.as_ref().is_some_and(is)
    }

    /// The call it makes, if it is one.
    pub(crate) fn call(&self) -> Option<&Call> {
        self.command.as_ref()?.call()
    }

    /// Whether it changes what the shard has installed.
    pub(crate) const fn installs(&self) -> bool {
        matches!(self.command, Some(Command::Install(_)))
    }

    /// The script that it is, if that [only reaps](Script::only_reaps).
    pub(crate) fn reaps(&self) -> Option<&Script> {
        if let Some(Command::Script(script)) = &self.command {
            Some(script).filter(|script| script.only_reaps())
        } else {
            None
        }
    }

    /// What it decides of a transaction across shards, if it does.
    pub(crate) const fn decides(&self) -> Option<&Decide> {
        if let Some(Command::Decide(decide)) = &self.command {
            Some(decide)
        } else {
            None
        }
    }

    /// How many bytes `ingress` takes, which asks this, as it travels in an
    /// order that a shard which keeps `callers` reads.
    pub(crate) fn length(&self, ingress: &Ingress, callers: &Callers) -> usize {
        let request = self.request();
        let spared = request.map_or(0, |call| callers.spares(call, ingress.expiry()));
        ingress.command().len().saturating_sub(spared)
    }

    /// The call it makes with a request that a user signed, if it does.
    pub(crate) fn request(&self) -> Option<&Call> {
        self.call().filter(|call| call.proof().is_some())
    }

    /// Whether it carries a request that a user signed for its very call, as
    /// [`Asked::is_by_user`] checks, of an app that meets the web as the call
    /// says. As the order applies, the ledger knows how it does, and whether it
    /// heard the app's word that the request's keys may start at.
    pub(crate) fn foretells(&self, name: &str, (now, trust): (Deadline, &Trust)) -> bool {
        self.request().is_some_and(|call| {
            let trust = trust.hearing(call.word());
            let face = if call.is_web() {
                Face::Handler
            } else {
                Face::Procedures
            };
            self.is_by_user(call, (name, face), (now, &trust)).is_ok()
        })
    }

    /// Whether a request it carries was checked.
    #[cfg(test)]
    pub(crate) fn is_checked(&self) -> bool {
        self.by_user.get().is_some()
    }

    /// Checks that `call`, which is its own, is the one its user signed the
    /// request for, at `now` with `trust`, of the space called `name`,
    /// whose app meets the web as `face`.
    ///
    /// # Errors
    ///
    /// As [`Unproven`] says.
    pub(crate) fn is_by_user(
        &self,
        call: &Call,
        (name, face): (&str, Face),
        (now, trust): (Deadline, &Trust),
    ) -> Result<(), Unproven> {
        stands(call, now, trust)?;
        let check = || (name.into(), face, asks(call, name, face));
        let (known, as_face, by_user) = self.by_user.get_or_init(check);
        if **known == *name && *as_face == face {
            *by_user
        } else {
            asks(call, name, face)
        }
    }
}

#[cfg(test)]
mod tests;
