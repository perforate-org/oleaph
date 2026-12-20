//! What became of each ingress the ledger applied lately, so that none
//! applies twice and a client can ask any replica how one settled.
//!
//! The ledger keeps a clock of its own: the latest time of the blocks it
//! decided, which never runs back, however a faulty leader dates its
//! block. An [`Ingress`](crate::Ingress) applies only while that clock is
//! no later than its expiry, and no more than [`WINDOW`] before it.
//!
//! Receipts are kept by [`Slot`]: the ingresses whose expiries fall in
//! the same [`SLOT`] of time. A slot is kept until the clock is [`KEPT`]
//! past the last expiry in it, and then forgotten whole: until then, an
//! ingress without a receipt whose expiry passed is known never to
//! apply. Within a slot, receipts are kept by [`Page`]: those whose ids
//! start with the same two bytes, which the state tree holds as one leaf.
//! However many ingresses a shard takes, a slot is never more than
//! 65536 leaves, and forgetting it never more than as many changes. The
//! clock and the receipts are part of the ledger's state, so that every
//! replica, and one that starts from a checkpoint, judges an ingress
//! alike.
//!
//! They encode as the clock, `u64`, the count of receipts, `u64`, then
//! for each, in order of slot and then of id, the id, the expiry, `u64`,
//! and the receipt: tag `0` and the [`Outcome`], tag `1` and the
//! [`Shard`], tag `2`, tag `3`, tag `4`, tag `5` and why the import was
//! refused, or tag `6` and the digest of the drafted part.

use std::collections::BTreeMap;
use std::io;
use std::ops::RangeInclusive;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::{Applied, Shard};
use oleaph_storage::{Outcome, PartDigest};

use super::imports::Unimported;
use crate::order::IngressId;
use crate::view::Time;

/// How long before its expiry an ingress may apply.
pub const WINDOW: Duration = Duration::from_secs(90);

/// How long a submitter gives an ingress, from its own clock: half a
/// minute short of [`WINDOW`], so that a ledger whose clock is a little
/// behind still takes it.
pub const LIFETIME: Duration = Duration::from_secs(60);

/// How long past the last expiry in its slot a receipt is kept, so that
/// a client that asks a little after its ingress expired still learns
/// what became of it.
pub const KEPT: Duration = Duration::from_secs(60);

/// How much time of expiries one slot of receipts spans: they are
/// forgotten a slot at a time.
pub const SLOT: Duration = Duration::from_secs(10);

/// [`SLOT`] in nanoseconds, the unit of [`Time`].
const SLOT_NANOS: u64 = match SLOT.as_secs().checked_mul(1_000_000_000) {
    Some(nanos) => nanos,
    None => u64::MAX,
};

/// The ingresses whose expiries fall in the same [`SLOT`] of time,
/// whose receipts are forgotten together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Slot(u64);

impl Slot {
    /// The slot of an ingress that expires at `expiry`.
    pub(crate) const fn of(expiry: Time) -> Self {
        match expiry.get().checked_div(SLOT_NANOS) {
            Some(number) => Self(number),
            None => Self(0),
        }
    }

    /// Its number.
    pub(crate) const fn get(self) -> u64 {
        self.0
    }

    /// The last expiry in it.
    const fn last(self) -> Time {
        Time::new(
            self.0
                .saturating_mul(SLOT_NANOS)
                .saturating_add(SLOT_NANOS.saturating_sub(1)),
        )
    }

    /// Whether the clock reading `now` still keeps its receipts.
    fn kept_at(self, now: Time) -> bool {
        self.last().after(KEPT) >= now
    }
}

/// The receipts of a [`Slot`] whose ingresses' ids start with the same
/// two bytes: one leaf of the state tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Page {
    slot: Slot,
    prefix: [u8; 2],
}

impl Page {
    /// The page of ingress `id`, which expires at `expiry`.
    pub(crate) const fn of(id: IngressId, expiry: Time) -> Self {
        Self::of_slot(Slot::of(expiry), id)
    }

    /// The page of `slot` that ingress `id` is on.
    const fn of_slot(slot: Slot, id: IngressId) -> Self {
        let [first, second, ..] = *id.as_bytes();
        Self {
            slot,
            prefix: [first, second],
        }
    }

    /// Its slot.
    pub(crate) const fn slot(self) -> Slot {
        self.slot
    }

    /// What the ids on it start with.
    pub(crate) const fn prefix(self) -> [u8; 2] {
        self.prefix
    }

    /// The ids it may hold.
    fn ids(self) -> RangeInclusive<IngressId> {
        let [first, second] = self.prefix;
        let mut low = [0; 32];
        let mut high = [u8::MAX; 32];
        for bound in [&mut low, &mut high] {
            let [one, two, ..] = bound;
            *one = first;
            *two = second;
        }
        IngressId::new(low)..=IngressId::new(high)
    }
}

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
        } else if Slot::of(expiry).kept_at(now) {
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
    /// The receipts of each slot kept, by id, with the expiry of each.
    slots: BTreeMap<Slot, BTreeMap<IngressId, (Time, Receipt)>>,
}

impl Receipts {
    /// No receipts, at the start of time.
    pub(crate) const fn new() -> Self {
        Self {
            now: Time::ZERO,
            slots: BTreeMap::new(),
        }
    }

    /// Moves the clock on to `time`, the time of a decided block, unless
    /// it is earlier, and forgets the slots it no longer keeps, telling
    /// `forgot` of each page they held.
    pub(crate) fn advance(&mut self, time: Time, mut forgot: impl FnMut(Page)) {
        self.now = self.now.max(time);
        while let Some(entry) = self.slots.first_entry() {
            let slot = *entry.key();
            if slot.kept_at(self.now) {
                break;
            }
            let mut pages: Vec<Page> = entry
                .remove()
                .into_keys()
                .map(|id| Page::of_slot(slot, id))
                .collect();
            pages.dedup();
            pages.into_iter().for_each(&mut forgot);
        }
    }

    /// The ledger's clock.
    pub(crate) const fn now(&self) -> Time {
        self.now
    }

    /// The receipts on `page`, with their ingresses and expiries, in
    /// order of id.
    pub(crate) fn page(&self, page: Page) -> impl Iterator<Item = (IngressId, Time, &Receipt)> {
        self.slots
            .get(&page.slot())
            .into_iter()
            .flat_map(move |kept| kept.range(page.ids()))
            .map(|(id, (expiry, receipt))| (*id, *expiry, receipt))
    }

    /// Every receipt kept, with its ingress and expiry, in order of slot
    /// and then of id.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (IngressId, Time, &Receipt)> {
        self.slots
            .values()
            .flatten()
            .map(|(id, (expiry, receipt))| (*id, *expiry, receipt))
    }

    /// The receipt of ingress `id`, which expires at `expiry`, if it is
    /// kept.
    fn get(&self, id: IngressId, expiry: Time) -> Option<&Receipt> {
        self.slots
            .get(&Slot::of(expiry))?
            .get(&id)
            .map(|(_, receipt)| receipt)
    }

    /// Whether the ingress `id`, which expires at `expiry`, applies now.
    pub(crate) fn admit(&self, id: IngressId, expiry: Time) -> Admission {
        if let Some(receipt) = self.get(id, expiry) {
            return Admission::Seen(receipt.clone());
        }
        if expiry < self.now || expiry > self.now.after(WINDOW) {
            Admission::Untimely
        } else {
            Admission::Fresh
        }
    }

    /// Keeps the receipt of the ingress `id`, which expires at `expiry`
    /// and applied: on the page it names.
    pub(crate) fn keep(&mut self, id: IngressId, expiry: Time, receipt: Receipt) -> Page {
        let _before = self
            .slots
            .entry(Slot::of(expiry))
            .or_default()
            .insert(id, (expiry, receipt));
        Page::of(id, expiry)
    }

    /// What became of the ingress `id`, which expires at `expiry`. One
    /// whose expiry the clock reached but did not pass may still apply:
    /// the next block may be no later.
    pub(crate) fn lookup(&self, id: IngressId, expiry: Time) -> Lookup {
        self.get(id, expiry).map_or_else(
            || Lookup::absent(expiry, self.now),
            |receipt| Lookup::Settled(receipt.clone()),
        )
    }

    /// Appends the encoding in the module docs.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.now.get().to_le_bytes());
        let count = self.slots.values().map(BTreeMap::len).sum::<usize>();
        let count = u64::try_from(count).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (id, expiry, receipt) in self.iter() {
            id.encode(out)?;
            out.extend_from_slice(&expiry.get().to_le_bytes());
            receipt.encode(out)?;
        }
        Ok(())
    }

    /// Reads what [`Receipts::encode`] wrote, which lists receipts in
    /// order of slot and then of id.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut receipts = Self {
            now: Time::new(reader.read()?),
            ..Self::new()
        };
        let count: u64 = reader.read()?;
        let mut last = None;
        for _ in 0..count {
            let id = IngressId::decode(reader)?;
            let expiry = Time::new(reader.read()?);
            let receipt = Receipt::decode(reader)?;
            let at = (Slot::of(expiry), id);
            if last.is_some_and(|last| last >= at) {
                return Err(DecodeError::Invalid);
            }
            last = Some(at);
            let _page = receipts.keep(id, expiry, receipt);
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

    use super::{Admission, KEPT, LIFETIME, Lookup, Page, Receipt, Receipts, SLOT, WINDOW};
    use crate::fixture;
    use crate::order::Ingress;
    use crate::order::IngressId;
    use crate::view::Time;

    /// [`WINDOW`] in nanoseconds.
    fn window() -> u64 {
        nanos(WINDOW)
    }

    fn nanos(length: std::time::Duration) -> u64 {
        u64::try_from(length.as_nanos()).unwrap()
    }

    /// The last expiry in the slot that starts at nanosecond 0.
    fn slot_end() -> u64 {
        nanos(SLOT).checked_sub(1).unwrap()
    }

    fn ingress(expiry: u64, nonce: u8) -> Ingress {
        fixture::ingress(expiry, nonce, b"c".to_vec())
    }

    fn keep(receipts: &mut Receipts, ingress: &Ingress, receipt: Receipt) {
        let _page = receipts.keep(ingress.id(), ingress.expiry(), receipt);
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
    fn a_submitter_gives_half_a_minute_to_spare() {
        assert_eq!(
            WINDOW.checked_sub(LIFETIME),
            Some(std::time::Duration::from_secs(30)),
            "spare"
        );
    }

    #[test]
    fn a_receipt_is_kept_about_two_minutes() {
        assert_eq!(
            LIFETIME
                .checked_add(KEPT)
                .and_then(|kept| kept.checked_add(SLOT)),
            Some(std::time::Duration::from_secs(130)),
            "from its submitter's clock, at most"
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
        let kept = slot_end().checked_add(nanos(KEPT)).unwrap();
        assert_eq!(lookup(ingress(10, 1), kept), Lookup::Expired, "still known");
        assert_eq!(
            lookup(ingress(10, 1), kept.checked_add(1).unwrap()),
            Lookup::Forgotten,
            "forgotten with its slot"
        );
    }

    #[test]
    fn receipts_are_forgotten_with_their_slot() {
        let mut receipts = at(0);
        let next = nanos(SLOT);
        keep(&mut receipts, &ingress(10, 0), committed(1));
        keep(&mut receipts, &ingress(20, 0), committed(2));
        keep(&mut receipts, &ingress(next, 0), committed(3));
        let kept = slot_end().checked_add(nanos(KEPT)).unwrap();
        let mut forgot = Vec::new();
        receipts.advance(Time::new(kept), |page| forgot.push(page));
        let settled = |held: &Receipts, ingress: Ingress| {
            matches!(
                held.lookup(ingress.id(), ingress.expiry()),
                Lookup::Settled(_)
            )
        };
        assert!(settled(&receipts, ingress(10, 0)), "kept");
        assert!(forgot.is_empty(), "nothing forgotten yet");
        receipts.advance(Time::new(kept.checked_add(1).unwrap()), |page| {
            forgot.push(page);
        });
        assert!(!settled(&receipts, ingress(10, 0)), "forgotten");
        assert!(!settled(&receipts, ingress(20, 0)), "with its slot");
        assert!(settled(&receipts, ingress(next, 0)), "the next slot kept");
        let mut pages = [ingress(10, 0), ingress(20, 0)]
            .map(|forgotten| Page::of(forgotten.id(), forgotten.expiry()))
            .to_vec();
        pages.sort_unstable();
        pages.dedup();
        assert_eq!(forgot, pages, "each page of it told once");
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
    fn a_page_holds_the_receipts_of_a_slot_whose_ids_start_alike() {
        let id = |first: u8, last: u8| {
            let mut bytes = [0; 32];
            bytes[0] = 1;
            bytes[1] = first;
            bytes[31] = last;
            IngressId::new(bytes)
        };
        let mut receipts = at(0);
        let page = receipts.keep(id(2, 9), Time::new(5), committed(1));
        let same = receipts.keep(id(2, 3), Time::new(6), committed(2));
        let other_prefix = receipts.keep(id(3, 0), Time::new(5), committed(3));
        let other_slot = receipts.keep(id(2, 1), Time::new(nanos(SLOT)), committed(4));
        assert_eq!(page, same, "the same slot and prefix");
        assert_ne!(page, other_prefix, "another prefix");
        assert_ne!(page, other_slot, "another slot");
        let held: Vec<_> = receipts.page(page).map(|(held, ..)| held).collect();
        assert_eq!(held, [id(2, 3), id(2, 9)], "in order of id");
        let all: Vec<_> = receipts.iter().map(|(each, ..)| each).collect();
        assert_eq!(
            all,
            [id(2, 3), id(2, 9), id(3, 0), id(2, 1)],
            "by slot, then id"
        );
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
