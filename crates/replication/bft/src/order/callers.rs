//! The chains of keys the shard's callers sent lately, by number: a member
//! puts the number in its block in place of the chain.
//!
//! A chain is two kilobytes or more, as a key that stands against a
//! quantum computer is, and a caller sends the same one with every order it
//! signs, and an app's user with every request. So the ledger keeps the
//! chain of each writer, and of each user, whose signature it checked, and
//! gives it the next number: every replica that applied the same heights
//! gives the same one. A member handed an order by a client *abridges* it,
//! if the ledger it holds then has the chains in it, and every replica
//! makes it *whole* again as it applies the height that holds it. What the
//! caller signed covers its ingresses, users' requests and all, by their
//! ids, which name the caller too. So an order made whole with a chain
//! other than its own is a forgery like any other: a member gains nothing
//! by a wrong number.
//!
//! Writers' chains and users' lie on two [`Shelf`]s, each with room and
//! numbers of its own, since anyone can be a user: however many there are,
//! they push no writer out. A member abridges an order only if its last
//! ingress expires while the shelves are sure to keep the chains: so as
//! long as it may apply, wherever it comes to lie, they are there.
//!
//! An abridged order encodes as tag 14, the count of the chains left out,
//! `u32`, for each the place in the rest where it belongs, `u32`, and its
//! number, `u64`, and then the rest: the order without them. The chain
//! right after the order's tag is its caller's, and any other a user's.
//! Each place is [`APART`] or more behind the one before, as signatures
//! come between, and a user's chain is short ([`USERS_LONGEST`]), so that
//! a few bytes of a member that lies do not grow to many.

use std::borrow::Cow;
use std::io::{self, Write};
use std::sync::Arc;

use memchr::memmem;
use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::Shard;
use oleaph_storage::{Call, SignedRequest};

use self::shelf::{Number, Shelf};
use super::addressee::Sittings;
use super::{Addressee, Order};
use crate::committee::Vouchers;
use crate::view::Time;
use crate::wire::{put_count, read_count};

mod shelf;

/// The tag of an abridged order.
const ABRIDGED: u8 = 14;

/// Where an order's own chain is: right after its tag.
const OWN: usize = 1;

/// How far apart the places of two chains in an order are at least, without
/// the chains.
const APART: usize = 64;

/// How long the place of a chain that is left out is, with its number.
const PLACE: usize = 12;

/// How many bytes of a chain are looked for first: enough to hold some of
/// its first key, which hardly any other holds.
const HEAD: usize = 32;

/// How many bytes writers' chains take at most: 4 MiB, two thousand of a
/// key each.
const WRITERS: usize = 4_194_304;

/// How many bytes users' chains take at most: 16 MiB, eight thousand of a
/// key each.
const USERS: usize = 16_777_216;

/// The longest chain of a user that is kept: a key that lets another speak
/// for it, or a key alone.
const USERS_LONGEST: usize = 8_192;

/// The chains a ledger keeps, and the committees that callers may have signed
/// for. A copy is as cheap as a few pointers, and
/// stays as it was.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Callers {
    sittings: Sittings,
    writers: Shelf<WRITERS>,
    users: Shelf<USERS>,
}

/// The chains an abridged order names, each with its shelf and number, or
/// none for one that is whole.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Lent(Vec<(Side, Number, Arc<[u8]>)>);

/// Which shelf a chain is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Writers,
    Users,
}

/// An order names a caller that is not kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unknown;

impl From<DecodeError> for Unknown {
    /// An order abridged in no way there is names no one either.
    fn from(_: DecodeError) -> Self {
        Self
    }
}

impl Callers {
    /// Learns that the committee of `vouchers` sits at `now`: callers sign
    /// for it from then on.
    pub(crate) fn sit(&mut self, vouchers: &Vouchers, now: Time) {
        self.sittings.sit(vouchers.name(), now);
    }

    /// Whom a caller may have signed an order to `shard` for, the likeliest
    /// first.
    pub(super) fn addressees(&self, shard: &Shard) -> Vec<Addressee> {
        self.sittings.of(shard).collect()
    }

    /// Learns that the writer of `chain`, as it encodes, sent an order that
    /// it signed at `now`.
    pub(crate) fn hear(&mut self, chain: &[u8], now: Time) {
        self.writers.hear(chain, now);
    }

    /// Learns that the user of `chain`, as it encodes, made a request that it
    /// signed, which a writer sent at `now`.
    pub(crate) fn hear_user(&mut self, chain: &[u8], now: Time) {
        if chain.len() <= USERS_LONGEST {
            self.users.hear(chain, now);
        }
    }

    /// `bytes`, the order `order` as it encodes, with a number in place of
    /// each chain it carries that every replica will know by it for as long
    /// as the order may apply. The order makes `requests` that users signed,
    /// in order.
    ///
    /// It is for whoever sends it to see that it comes back whole: a user's
    /// chain that is the caller's own too may be left out in its place.
    pub(super) fn abridged<'a>(
        &self,
        (order, bytes): (&Order, Vec<u8>),
        requests: impl IntoIterator<Item = &'a Call>,
    ) -> Vec<u8> {
        let speaker = if let Order::Command(signed) = order {
            Some((signed.chain(), signed.expiry()))
        } else if let Order::Batch(batch) = order {
            batch.expiry().map(|expiry| (batch.chain(), expiry))
        } else {
            None
        };
        let Some((chain, expiry)) = speaker else {
            return bytes;
        };
        let mut short = Abridging::new(&bytes);
        if let Some(number) = self.writers.lasting(&chain, expiry) {
            short.leave_out(&chain, number);
        }
        for request in requests {
            let user = request.proof().map(SignedRequest::keys);
            let user = user.unwrap_or_default();
            if let Some(number) = self.users.lasting(&user, expiry) {
                short.leave_out(&user, number);
            }
        }
        short.finish().unwrap_or(bytes)
    }

    /// How many bytes shorter an order that expires at `expiry` travels for
    /// the number in place of the chain of whoever signed `request`.
    pub(super) fn spares(&self, request: &Call, expiry: Time) -> usize {
        let user = request.proof().map(SignedRequest::keys);
        let user = user.unwrap_or_default();
        let lasting = self.users.lasting(&user, expiry);
        lasting.map_or(0, |_| user.len().saturating_sub(PLACE))
    }

    /// The chain whose number is `number` on the shelf of `side`, if it is
    /// kept.
    fn chain(&self, side: Side, number: Number) -> Option<&Arc<[u8]>> {
        match side {
            Side::Writers => self.writers.chain(number),
            Side::Users => self.users.chain(number),
        }
    }

    /// Whether every one of the chains `lent` is still kept by its number.
    pub(crate) fn lend(&self, lent: &Lent) -> bool {
        lent.0.iter().all(|(side, number, chain)| {
            let kept = self.chain(*side, *number);
            kept.is_some_and(|kept| Arc::ptr_eq(kept, chain) || kept == chain)
        })
    }

    /// The order of the bytes `order`, whole, with the chains it named: as it
    /// is, if it was not abridged.
    ///
    /// # Errors
    ///
    /// When it was, by a chain that is not kept, or not as an order is.
    pub(crate) fn whole<'a>(&self, order: &'a [u8]) -> Result<(Cow<'a, [u8]>, Lent), Unknown> {
        let Some((&ABRIDGED, body)) = order.split_first() else {
            return Ok((Cow::Borrowed(order), Lent::default()));
        };
        let mut reader = Reader::new(body);
        let mut chains = Vec::new();
        let mut lent = Lent::default();
        // Where the next chain may be, at the soonest.
        let mut soonest = OWN;
        for _ in 0..read_count(&mut reader)? {
            let at = usize::try_from(reader.read::<u32>()?).map_err(|_| Unknown)?;
            let number = Number::read(&mut reader)?;
            if at < soonest {
                return Err(Unknown);
            }
            soonest = at.saturating_add(APART);
            let side = if at == OWN {
                Side::Writers
            } else {
                Side::Users
            };
            let chain = self.chain(side, number).ok_or(Unknown)?;
            chains.push(at);
            lent.0.push((side, number, Arc::clone(chain)));
        }
        let mut rest = reader.take(reader.remaining())?;
        let chains_take = lent.0.iter().map(|(_, _, chain)| chain.len());
        let length = chains_take.fold(rest.len(), usize::saturating_add);
        let mut whole = Vec::with_capacity(length);
        let mut passed = 0_usize;
        for (at, (_, _, chain)) in chains.into_iter().zip(&lent.0) {
            let gap = at.saturating_sub(passed);
            let (before, after) = rest.split_at_checked(gap).ok_or(Unknown)?;
            whole.extend_from_slice(before);
            whole.extend_from_slice(chain);
            (rest, passed) = (after, at);
        }
        whole.extend_from_slice(rest);
        Ok((Cow::Owned(whole), lent))
    }

    /// Writes the writers' shelf and the users' to `out`, and returns the
    /// chunks that hold their chains, as [`Shelf::encode`] says.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub(crate) fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<Vec<Vec<u8>>> {
        self.sittings.encode(out)?;
        let mut chunks = self.writers.encode(out)?;
        chunks.extend(self.users.encode(out)?);
        Ok(chunks)
    }

    /// Reads what [`Callers::encode`] wrote, the chains out of `chunks`.
    ///
    /// # Errors
    ///
    /// When it wrote no such thing.
    pub(crate) fn decode<'a>(
        reader: &mut Reader<'_>,
        chunks: &mut impl Iterator<Item = &'a [u8]>,
    ) -> Result<Self, DecodeError> {
        Ok(Self {
            sittings: Sittings::decode(reader)?,
            writers: Shelf::decode(reader, chunks)?,
            users: Shelf::decode(reader, chunks)?,
        })
    }
}

/// An order as chains are left out of it, first to last.
struct Abridging<'a> {
    /// What follows the last chain left out.
    left: &'a [u8],
    /// What came before it, without the chains.
    rest: Vec<u8>,
    /// The places of the chains in `rest`, and their numbers.
    places: Vec<(u32, Number)>,
}

impl<'a> Abridging<'a> {
    const fn new(order: &'a [u8]) -> Self {
        Self {
            left: order,
            rest: Vec::new(),
            places: Vec::new(),
        }
    }

    /// Leaves out the next `chain` there is, with `number` for it, unless
    /// it comes sooner than one may.
    fn leave_out(&mut self, chain: &[u8], number: Number) {
        // A short needle is found much sooner than one of a key's length.
        let head = chain.get(..HEAD).unwrap_or(chain);
        let Some(gap) = memmem::find_iter(self.left, head)
            .find(|at| self.left.split_at(*at).1.starts_with(chain))
        else {
            return;
        };
        let (before, from) = self.left.split_at(gap);
        let Ok(at) = u32::try_from(self.rest.len().saturating_add(gap)) else {
            return;
        };
        if !self.places.is_empty() && gap < APART {
            return;
        }
        self.places.push((at, number));
        self.rest.extend_from_slice(before);
        self.left = from.strip_prefix(chain).unwrap_or(from);
    }

    /// The abridged order, if anything was left out.
    fn finish(self) -> Option<Vec<u8>> {
        let mut out = vec![ABRIDGED];
        put_count(&mut out, self.places.len()).ok()?;
        for (at, number) in &self.places {
            out.extend_from_slice(&at.to_le_bytes());
            number.put(&mut out);
        }
        out.extend_from_slice(&self.rest);
        out.extend_from_slice(self.left);
        (!self.places.is_empty()).then_some(out)
    }
}

#[cfg(test)]
mod tests;
