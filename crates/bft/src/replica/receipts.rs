//! What became of each ingress the ledger applied lately, so that none
//! applies twice and a client can ask any replica how one settled.
//!
//! An [`Ingress`](crate::Ingress) applies only at a height no later than
//! its expiry, and no more than [`WINDOW`] blocks before it. Its
//! [`Receipt`] is kept until the ledger is [`WINDOW`] blocks past its
//! expiry: until then, an ingress without a receipt whose expiry passed is
//! known never to apply. The receipts are part of the ledger's state, so
//! that every replica, and one that starts from a checkpoint, judges an
//! ingress alike.
//!
//! They encode as their count, `u64`, then for each, in order of id, the
//! id, the expiry, `u64`, and the receipt: tag `0` and the [`Outcome`],
//! tag `1` and the [`Shard`], or tag `2`.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::{Applied, Shard};
use oleaph_storage::Outcome;

use crate::block::IngressId;
use crate::checkpoint::Height;

/// How many blocks before its expiry an ingress may apply, and how many
/// after it its receipt is kept.
pub const WINDOW: u64 = 1024;

const DATA: u8 = 0;
const MISROUTED: u8 = 1;
const UNAPPLIED: u8 = 2;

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

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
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
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            DATA => Ok(Self::Data(Outcome::decode(reader)?)),
            MISROUTED => Ok(Self::Misrouted(Shard::decode(reader)?)),
            UNAPPLIED => Ok(Self::Unapplied),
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

/// Whether an ingress decided at some height applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Admission {
    /// It applies.
    Fresh,
    /// Its expiry passed, or lies more than [`WINDOW`] blocks ahead.
    Untimely,
    /// It applied before, as this receipt says.
    Seen(Receipt),
}

/// The receipts of the ingress the ledger applied lately.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Receipts {
    by_id: BTreeMap<IngressId, (Height, Receipt)>,
    /// The same ids, by expiry, to forget them in order.
    by_expiry: BTreeSet<(Height, IngressId)>,
}

impl Receipts {
    /// No receipts.
    pub(crate) const fn new() -> Self {
        Self {
            by_id: BTreeMap::new(),
            by_expiry: BTreeSet::new(),
        }
    }

    /// Whether the ingress `id`, which expires at `expiry`, applies in
    /// the block at `height`.
    pub(crate) fn admit(&self, id: IngressId, expiry: Height, height: Height) -> Admission {
        if let Some((_, receipt)) = self.by_id.get(&id) {
            return Admission::Seen(receipt.clone());
        }
        let expiry = expiry.get();
        if expiry < height.get() || expiry > height.get().saturating_add(WINDOW) {
            Admission::Untimely
        } else {
            Admission::Fresh
        }
    }

    /// Keeps the receipt of the ingress `id`, which expires at `expiry`
    /// and applied.
    pub(crate) fn keep(&mut self, id: IngressId, expiry: Height, receipt: Receipt) {
        let _new = self.by_expiry.insert((expiry, id));
        let _before = self.by_id.insert(id, (expiry, receipt));
    }

    /// Forgets the receipts whose expiry lies more than [`WINDOW`] blocks
    /// before `height`.
    pub(crate) fn forget(&mut self, height: Height) {
        while let Some(&(expiry, id)) = self.by_expiry.first() {
            if expiry.get().saturating_add(WINDOW) >= height.get() {
                break;
            }
            let _forgotten = self.by_expiry.pop_first();
            let _receipt = self.by_id.remove(&id);
        }
    }

    /// What became of the ingress `id`, which expires at `expiry`, once
    /// the block at `height` applied.
    pub(crate) fn lookup(&self, id: IngressId, expiry: Height, height: Height) -> Lookup {
        let expiry = expiry.get();
        match self.by_id.get(&id) {
            Some((_, receipt)) => Lookup::Settled(receipt.clone()),
            None if expiry > height.get() => Lookup::Pending,
            None if expiry.saturating_add(WINDOW) >= height.get() => Lookup::Expired,
            None => Lookup::Forgotten,
        }
    }

    /// Appends the encoding in the module docs.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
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
        let count: u64 = reader.read()?;
        let mut receipts = Self::default();
        for _ in 0..count {
            let id = IngressId::decode(reader)?;
            let expiry = Height::new(reader.read()?);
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

    use super::{Admission, Lookup, Receipt, Receipts, WINDOW};
    use crate::block::{Ingress, Nonce};
    use crate::checkpoint::Height;

    fn ingress(expiry: u64, nonce: u8) -> Ingress {
        Ingress::new(Height::new(expiry), Nonce::new([nonce; 16]), b"c".to_vec())
    }

    fn keep(receipts: &mut Receipts, ingress: &Ingress, receipt: Receipt) {
        receipts.keep(ingress.id(), ingress.expiry(), receipt);
    }

    fn admit(receipts: &Receipts, ingress: &Ingress, height: u64) -> Admission {
        receipts.admit(ingress.id(), ingress.expiry(), Height::new(height))
    }

    fn committed(version: u64) -> Receipt {
        Receipt::Data(Outcome::Committed(Version::new(version)))
    }

    #[test]
    fn an_ingress_applies_once_and_only_in_its_window() {
        let mut receipts = Receipts::default();
        let late = WINDOW + 10;
        let cases = [
            (ingress(10, 0), Height::new(10), Admission::Fresh),
            (ingress(10, 0), Height::new(11), Admission::Untimely),
            (ingress(late, 0), Height::new(10), Admission::Fresh),
            (ingress(late + 1, 0), Height::new(10), Admission::Untimely),
        ];
        for (ingress, height, admission) in cases {
            let admitted = receipts.admit(ingress.id(), ingress.expiry(), height);
            assert_eq!(admitted, admission, "{ingress:?} at {height}");
        }
        keep(&mut receipts, &ingress(10, 0), committed(1));
        assert_eq!(
            admit(&receipts, &ingress(10, 0), 11),
            Admission::Seen(committed(1)),
            "seen, even past its expiry"
        );
        assert_eq!(
            admit(&receipts, &ingress(10, 1), 5),
            Admission::Fresh,
            "another nonce"
        );
    }

    #[test]
    fn a_lookup_tells_pending_from_expired_from_forgotten() {
        let mut receipts = Receipts::default();
        keep(&mut receipts, &ingress(10, 0), committed(1));
        let at = |ingress: Ingress, height| {
            receipts.lookup(ingress.id(), ingress.expiry(), Height::new(height))
        };
        assert_eq!(
            at(ingress(10, 0), 3),
            Lookup::Settled(committed(1)),
            "settled"
        );
        assert_eq!(at(ingress(10, 1), 9), Lookup::Pending, "may apply yet");
        assert_eq!(at(ingress(10, 1), 10), Lookup::Expired, "never applies");
        assert_eq!(
            at(ingress(10, 1), 10 + WINDOW),
            Lookup::Expired,
            "still known"
        );
        assert_eq!(
            at(ingress(10, 1), 11 + WINDOW),
            Lookup::Forgotten,
            "forgotten"
        );
    }

    #[test]
    fn receipts_are_forgotten_a_window_past_their_expiry() {
        let mut receipts = Receipts::default();
        keep(&mut receipts, &ingress(10, 0), committed(1));
        keep(&mut receipts, &ingress(20, 0), committed(2));
        receipts.forget(Height::new(10 + WINDOW));
        let at = |held: &Receipts, ingress: Ingress| {
            held.lookup(ingress.id(), ingress.expiry(), Height::new(9))
        };
        assert_eq!(
            at(&receipts, ingress(10, 0)),
            Lookup::Settled(committed(1)),
            "kept"
        );
        receipts.forget(Height::new(11 + WINDOW));
        assert_eq!(at(&receipts, ingress(10, 0)), Lookup::Pending, "forgotten");
        assert_eq!(
            at(&receipts, ingress(20, 0)),
            Lookup::Settled(committed(2)),
            "later kept"
        );
        let mut empty = Receipts::default();
        empty.forget(Height::new(u64::MAX));
        assert_eq!(empty, Receipts::default(), "nothing to forget");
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
        let entry = one[8..].to_vec();
        let twice = [2_u64.to_le_bytes().as_slice(), &entry, &entry].concat();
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
        ]
    }

    proptest! {
        #[test]
        fn receipts_round_trip(
            entries in proptest::collection::vec((any::<u64>(), any::<u8>(), receipt()), 0..8),
        ) {
            let mut receipts = Receipts::default();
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
