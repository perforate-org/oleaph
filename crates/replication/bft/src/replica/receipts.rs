//! What became of each ingress the ledger applied lately, so that none
//! applies twice and a client can ask any replica how one settled.
//!
//! The ledger keeps a clock of its own: the latest time of the blocks it
//! decided, which never runs back, however a faulty leader dates its
//! block. An [`Ingress`](crate::Ingress) applies only while that clock is
//! no later than its expiry, and no more than [`WINDOW`] before it. Its
//! [`Receipt`] is kept until the clock is [`WINDOW`] past its expiry:
//! until then, an ingress without a receipt whose expiry passed is known
//! never to apply. The clock and the receipts are part of the ledger's
//! state, so that every replica, and one that starts from a checkpoint,
//! judges an ingress alike.
//!
//! They encode as the clock, `u64`, the count of receipts, `u64`, then
//! for each, in order of id, the id, the expiry, `u64`, and the receipt:
//! tag `0` and the [`Outcome`], tag `1` and the [`Shard`], tag `2`, tag
//! `3`, tag `4`, or tag `5` and why the import was refused.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::{Applied, Shard};
use oleaph_storage::{Outcome, PartDigest};

use super::imports::Unimported;
use crate::chain::block::IngressId;
use crate::view::Time;

/// How long before its expiry an ingress may apply, and how long after it
/// its receipt is kept: five minutes, as on the Internet Computer.
pub const WINDOW: Duration = Duration::from_secs(5 * 60);

/// How long a submitter gives an ingress, from its own clock: a minute
/// short of [`WINDOW`], so that a ledger whose clock is a little behind
/// still takes it.
pub const LIFETIME: Duration = Duration::from_secs(4 * 60);

const DATA: u8 = 0;
const MISROUTED: u8 = 1;
const UNAPPLIED: u8 = 2;
const FORBIDDEN: u8 = 3;
const IMPORTED: u8 = 4;
const UNIMPORTED: u8 = 5;
const DRAFTED: u8 = 6;

/// What became of an ingress that a decided block held in time.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Receipt {
    /// Its command applied, or aborted.
    Data(Outcome),
    /// Its command does not fit the shard as it is: this is the shard.
    Misrouted(Shard),
    /// It changed nothing and has nothing to say: it did not decode, or
    /// asked what only a crash fault tolerant shard does.
    Unapplied,
    /// Its sender may not write to the shard.
    Forbidden,
    /// It was a step of an import, which the ledger took; a seal that
    /// wrote has the receipt of its write instead.
    Imported,
    /// It was a step of an import, which the ledger refused.
    Unimported(Unimported),
    /// It was the draft of an import, whose part has this digest.
    Drafted(PartDigest),
}

impl Receipt {
    /// The receipt of a command that applied as `applied`.
    pub(crate) fn of(applied: &Applied) -> Self {
        match applied {
            Applied::Data(outcome) => Self::Data(outcome.clone()),
            Applied::Misrouted(shard) => Self::Misrouted(shard.clone()),
            Applied::Split(_) | Applied::Locked | _ => Self::Unapplied,
        }
    }

    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Data(outcome) => {
                out.push(DATA);
                outcome.encode(out)
            }
            Self::Misrouted(shard) => {
                out.push(MISROUTED);
                shard.encode(out)
            }
            Self::Unapplied => {
                out.push(UNAPPLIED);
                Ok(())
            }
            Self::Forbidden => {
                out.push(FORBIDDEN);
                Ok(())
            }
            Self::Imported => {
                out.push(IMPORTED);
                Ok(())
            }
            Self::Unimported(unimported) => {
                out.push(UNIMPORTED);
                unimported.encode(out);
                Ok(())
            }
            Self::Drafted(digest) => {
                out.push(DRAFTED);
                out.extend_from_slice(digest.as_bytes());
                Ok(())
            }
        }
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            DATA => Ok(Self::Data(Outcome::decode(reader)?)),
            MISROUTED => Ok(Self::Misrouted(Shard::decode(reader)?)),
            UNAPPLIED => Ok(Self::Unapplied),
            FORBIDDEN => Ok(Self::Forbidden),
            IMPORTED => Ok(Self::Imported),
            UNIMPORTED => Ok(Self::Unimported(Unimported::decode(reader)?)),
            DRAFTED => Ok(Self::Drafted(PartDigest::new(reader.read()?))),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// What a replica knows of an ingress.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Lookup {
    /// A decided block held it in time, and this is what became of it.
    Settled(Receipt),
    /// No decided block held it in time yet; one still may.
    Pending,
    /// Its expiry passed before a decided block held it: it never applies.
    Expired,
    /// Its expiry is so long past that its receipt, if it had one, is
    /// forgotten.
    Forgotten,
}

impl Lookup {
    /// What became of an ingress with no receipt, which expires at
    /// `expiry`, when the ledger's clock reads `now`. One whose expiry the
    /// clock reached but did not pass may still apply: the next block may
    /// be no later.
    pub(crate) fn absent(expiry: Time, now: Time) -> Self {
        if expiry >= now {
            Self::Pending
        } else if expiry.after(WINDOW) >= now {
            Self::Expired
        } else {
            Self::Forgotten
        }
    }
}

/// Whether an ingress decided at some height applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Admission {
    /// It applies.
    Fresh,
    /// Its expiry passed, or lies more than [`WINDOW`] ahead.
    Untimely,
    /// It applied before, as this receipt says.
    Seen(Receipt),
}

/// The ledger's clock, and the receipts of the ingress it applied lately.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Receipts {
    /// The latest time of a decided block.
    now: Time,
    by_id: BTreeMap<IngressId, (Time, Receipt)>,
    /// The same ids, by expiry, to forget them in order.
    by_expiry: BTreeSet<(Time, IngressId)>,
}

impl Receipts {
    /// No receipts, at the start of time.
    pub(crate) const fn new() -> Self {
        Self {
            now: Time::ZERO,
            by_id: BTreeMap::new(),
            by_expiry: BTreeSet::new(),
        }
    }

    /// Moves the clock on to `time`, the time of a decided block, unless
    /// it is earlier, and forgets the receipts whose expiry lies more than
    /// [`WINDOW`] before the clock, telling `forgot` of each.
    pub(crate) fn advance(&mut self, time: Time, mut forgot: impl FnMut(IngressId)) {
        self.now = self.now.max(time);
        while let Some(&(expiry, id)) = self.by_expiry.first() {
            if expiry.after(WINDOW) >= self.now {
                break;
            }
            let _forgotten = self.by_expiry.pop_first();
            let _receipt = self.by_id.remove(&id);
            forgot(id);
        }
    }

    /// The ledger's clock.
    pub(crate) const fn now(&self) -> Time {
        self.now
    }

    /// The expiry and receipt of ingress `id`, if it is kept.
    pub(crate) fn get(&self, id: IngressId) -> Option<(Time, &Receipt)> {
        self.by_id
            .get(&id)
            .map(|(expiry, receipt)| (*expiry, receipt))
    }

    /// Every receipt kept, with its ingress and expiry, in order of id.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (IngressId, Time, &Receipt)> {
        self.by_id
            .iter()
            .map(|(id, (expiry, receipt))| (*id, *expiry, receipt))
    }

    /// Whether the ingress `id`, which expires at `expiry`, applies now.
    pub(crate) fn admit(&self, id: IngressId, expiry: Time) -> Admission {
        if let Some((_, receipt)) = self.by_id.get(&id) {
            return Admission::Seen(receipt.clone());
        }
        if expiry < self.now || expiry > self.now.after(WINDOW) {
            Admission::Untimely
        } else {
            Admission::Fresh
        }
    }

    /// Keeps the receipt of the ingress `id`, which expires at `expiry`
    /// and applied.
    pub(crate) fn keep(&mut self, id: IngressId, expiry: Time, receipt: Receipt) {
        let _new = self.by_expiry.insert((expiry, id));
        let _before = self.by_id.insert(id, (expiry, receipt));
    }

    /// What became of the ingress `id`, which expires at `expiry`. One
    /// whose expiry the clock reached but did not pass may still apply:
    /// the next block may be no later.
    pub(crate) fn lookup(&self, id: IngressId, expiry: Time) -> Lookup {
        self.by_id.get(&id).map_or_else(
            || Lookup::absent(expiry, self.now),
            |(_, receipt)| Lookup::Settled(receipt.clone()),
        )
    }

    /// Appends the encoding in the module docs.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.now.get().to_le_bytes());
        let count = u64::try_from(self.by_id.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (id, (expiry, receipt)) in &self.by_id {
            id.encode(out)?;
            out.extend_from_slice(&expiry.get().to_le_bytes());
            receipt.encode(out)?;
        }
        Ok(())
    }

    /// Reads what [`Receipts::encode`] wrote, which lists ids in order.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut receipts = Self {
            now: Time::new(reader.read()?),
            ..Self::new()
        };
        let count: u64 = reader.read()?;
        for _ in 0..count {
            let id = IngressId::decode(reader)?;
            let expiry = Time::new(reader.read()?);
            let receipt = Receipt::decode(reader)?;
            if receipts
                .by_id
                .last_key_value()
                .is_some_and(|(last, _)| *last >= id)
            {
                return Err(DecodeError::Invalid);
            }
            let _new = receipts.by_expiry.insert((expiry, id));
            let _before = receipts.by_id.insert(id, (expiry, receipt));
        }
        Ok(receipts)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_shard::{Applied, ShardState};
    use oleaph_storage::{Outcome, Version};
    use proptest::prelude::*;

    use super::{Admission, LIFETIME, Lookup, Receipt, Receipts, WINDOW};
    use crate::chain::block::Ingress;
    use crate::fixture;
    use crate::view::Time;

    /// [`WINDOW`] in nanoseconds.
    fn window() -> u64 {
        u64::try_from(WINDOW.as_nanos()).unwrap()
    }

    fn ingress(expiry: u64, nonce: u8) -> Ingress {
        fixture::ingress(expiry, nonce, b"c".to_vec())
    }

    fn keep(receipts: &mut Receipts, ingress: &Ingress, receipt: Receipt) {
        receipts.keep(ingress.id(), ingress.expiry(), receipt);
    }

    /// Receipts whose clock reads `now`.
    fn at(now: u64) -> Receipts {
        let mut receipts = Receipts::default();
        receipts.advance(Time::new(now), |_| {});
        receipts
    }

    fn committed(version: u64) -> Receipt {
        Receipt::Data(Outcome::Committed(Version::new(version)))
    }

    #[test]
    fn an_ingress_applies_once_and_only_in_its_window() {
        let late = window() + 10;
        let cases = [
            (ingress(10, 0), 10, Admission::Fresh),
            (ingress(10, 0), 11, Admission::Untimely),
            (ingress(late, 0), 10, Admission::Fresh),
            (ingress(late + 1, 0), 10, Admission::Untimely),
        ];
        for (ingress, now, admission) in cases {
            let admitted = at(now).admit(ingress.id(), ingress.expiry());
            assert_eq!(admitted, admission, "{ingress:?} at {now}");
        }
        let mut receipts = at(5);
        keep(&mut receipts, &ingress(10, 0), committed(1));
        receipts.advance(Time::new(11), |_| {});
        let admit = |ingress: Ingress| receipts.admit(ingress.id(), ingress.expiry());
        assert_eq!(
            admit(ingress(10, 0)),
            Admission::Seen(committed(1)),
            "seen, even past its expiry"
        );
        assert_eq!(admit(ingress(20, 1)), Admission::Fresh, "another nonce");
    }

    #[test]
    fn a_submitter_gives_a_minute_to_spare() {
        assert_eq!(
            WINDOW.checked_sub(LIFETIME),
            Some(std::time::Duration::from_secs(60)),
            "spare"
        );
    }

    #[test]
    fn the_clock_never_runs_back() {
        let mut receipts = at(20);
        receipts.advance(Time::new(5), |_| {});
        assert_eq!(receipts, at(20), "an early block leaves it");
        let late = ingress(15, 0);
        assert_eq!(
            receipts.admit(late.id(), late.expiry()),
            Admission::Untimely,
            "judged by the later time"
        );
    }

    #[test]
    fn a_lookup_tells_pending_from_expired_from_forgotten() {
        let mut held = at(3);
        keep(&mut held, &ingress(10, 0), committed(1));
        let lookup = |ingress: Ingress, now| {
            let mut receipts = held.clone();
            receipts.now = Time::new(now);
            receipts.lookup(ingress.id(), ingress.expiry())
        };
        assert_eq!(
            lookup(ingress(10, 0), 3),
            Lookup::Settled(committed(1)),
            "settled"
        );
        assert_eq!(lookup(ingress(10, 1), 9), Lookup::Pending, "may apply yet");
        assert_eq!(
            lookup(ingress(10, 1), 10),
            Lookup::Pending,
            "the next block may be as early"
        );
        assert_eq!(lookup(ingress(10, 1), 11), Lookup::Expired, "never applies");
        assert_eq!(
            lookup(ingress(10, 1), 10 + window()),
            Lookup::Expired,
            "still known"
        );
        assert_eq!(
            lookup(ingress(10, 1), 11 + window()),
            Lookup::Forgotten,
            "forgotten"
        );
    }

    #[test]
    fn receipts_are_forgotten_a_window_past_their_expiry() {
        let mut receipts = at(0);
        keep(&mut receipts, &ingress(10, 0), committed(1));
        keep(&mut receipts, &ingress(20, 0), committed(2));
        receipts.advance(Time::new(10 + window()), |_| {});
        let settled = |held: &Receipts, ingress: Ingress| {
            matches!(
                held.lookup(ingress.id(), ingress.expiry()),
                Lookup::Settled(_)
            )
        };
        assert!(settled(&receipts, ingress(10, 0)), "kept");
        receipts.advance(Time::new(11 + window()), |_| {});
        assert!(!settled(&receipts, ingress(10, 0)), "forgotten");
        assert!(settled(&receipts, ingress(20, 0)), "later kept");
        let mut empty = Receipts::default();
        empty.advance(Time::new(u64::MAX), |_| {});
        assert_eq!(empty, at(u64::MAX), "nothing to forget");
    }

    #[test]
    fn a_receipt_says_what_applied() {
        let shard = ShardState::default().shard().clone();
        let cases = [
            (
                Applied::Data(Outcome::Committed(Version::new(3))),
                committed(3),
            ),
            (Applied::Misrouted(shard.clone()), Receipt::Misrouted(shard)),
            (Applied::Locked, Receipt::Unapplied),
        ];
        for (applied, receipt) in cases {
            assert_eq!(Receipt::of(&applied), receipt, "{applied:?}");
        }
    }

    #[test]
    fn receipts_out_of_order_are_refused() {
        let mut receipts = Receipts::default();
        keep(&mut receipts, &ingress(10, 0), Receipt::Unapplied);
        let mut one = Vec::new();
        receipts.encode(&mut one).unwrap();
        let entry = one[16..].to_vec();
        let twice = [
            0_u64.to_le_bytes().as_slice(),
            &2_u64.to_le_bytes(),
            &entry,
            &entry,
        ]
        .concat();
        assert_eq!(
            Receipts::decode(&mut Reader::new(&twice)),
            Err(DecodeError::Invalid),
            "the same id twice"
        );
        let mut tagged = one.clone();
        let last = tagged.len() - 1;
        tagged[last] = 7;
        assert_eq!(
            Receipts::decode(&mut Reader::new(&tagged)),
            Err(DecodeError::Tag(7)),
            "an unknown receipt"
        );
    }

    fn receipt() -> impl Strategy<Value = Receipt> {
        prop_oneof![
            any::<u64>().prop_map(committed),
            Just(Receipt::Misrouted(ShardState::default().shard().clone())),
            Just(Receipt::Unapplied),
            Just(Receipt::Forbidden),
            Just(Receipt::Imported),
            any::<[u8; 32]>()
                .prop_map(|digest| Receipt::Drafted(oleaph_storage::PartDigest::new(digest))),
            any::<u64>().prop_map(|missing| Receipt::Unimported(
                super::super::imports::Unimported::Missing(missing)
            )),
            Just(Receipt::Unimported(
                super::super::imports::Unimported::Ruled
            )),
        ]
    }

    proptest! {
        #[test]
        fn receipts_round_trip(
            now in any::<u64>(),
            entries in proptest::collection::vec((any::<u64>(), any::<u8>(), receipt()), 0..8),
        ) {
            let mut receipts = at(now);
            for (expiry, nonce, receipt) in entries {
                keep(&mut receipts, &ingress(expiry, nonce), receipt);
            }
            let mut out = Vec::new();
            receipts.encode(&mut out).unwrap();
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Receipts::decode(&mut reader), Ok(receipts));
            prop_assert!(reader.finish().is_ok(), "all of it");
        }

        #[test]
        fn decoding_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
            let _decoded = Receipts::decode(&mut Reader::new(&bytes));
        }
    }
}
