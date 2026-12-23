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
//! start with the same twelve bits, which the state tree holds as one leaf.
//! However many ingresses a shard takes, a slot is never more than
//! 4096 leaves, and forgetting it never more than as many changes. The
//! clock and the receipts are part of the ledger's state, so that every
//! replica, and one that starts from a checkpoint, judges an ingress
//! alike.
//!
//! A slot takes receipts for half a minute or so of the two minutes and
//! more it is kept, so most of what a checkpoint holds the one before
//! held too. The receipts of a slot therefore encode in the order they
//! came, as they come, in chunks that never change once they are full
//! ([`Roll`]): a checkpoint costs what came since the last one.
//!
//! They encode as the clock, `u64`, the count of slots, `u32`, and for
//! each, in order, its number, `u64`, and how many chunks hold its
//! receipts, `u32`; then the chunks, of receipts one after another: the
//! id, the expiry, `u64`, and the receipt: tag `0` and the [`Outcome`], tag `1` and the
//! [`Shard`], tag `2`, tag `3`, tag `4`, tag `5` and why the import was
//! refused, or tag `6` and the digest of the drafted part.

use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::{Applied, Shard};
use oleaph_storage::{Outcome, PartDigest};

use super::imports::Unimported;
use super::pieces::{Piece, Roll};
use crate::order::IngressId;
use crate::view::Time;
use crate::wire::put_count;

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
/// twelve bits: one leaf of the state tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Page {
    slot: Slot,
    prefix: [u8; 2],
}

impl Page {
    /// The page of ingress `id`, which expires at `expiry`.
    pub(crate) const fn of(id: IngressId, expiry: Time) -> Self {
        Self {
            slot: Slot::of(expiry),
            prefix: prefix(id),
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
}

/// The twelve bits `id` starts with, and four zeros. With all sixteen a
/// page held two or three receipts at 18,000 writes a second, and its leaf
/// took as much memory in the state tree as they did.
const fn prefix(id: IngressId) -> [u8; 2] {
    let [first, second, ..] = *id.as_bytes();
    [first, second & 0xf0]
}

/// The bytes of the count a page's leaf starts with.
const COUNT: usize = 4;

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
    /// The receipt of ingress `id` in `content`, which is what
    /// [`Receipts::content`] gives of a page, if it is there.
    pub(crate) fn on_page(content: &[u8], id: IngressId) -> Result<Option<Self>, DecodeError> {
        let mut entries = Entries::of(content)?;
        let mut found = None;
        while let Some((listed, _, receipt)) = entries.next()? {
            if listed == id {
                found = Some(receipt);
            }
        }
        entries.finish()?;
        Ok(found)
    }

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

/// The entries of a page's leaf, in order: each an ingress, its expiry
/// and its receipt.
struct Entries<'a> {
    reader: Reader<'a>,
    /// How many are still to come.
    left: u32,
}

impl<'a> Entries<'a> {
    fn of(content: &'a [u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(content);
        let left = reader.read()?;
        Ok(Self { reader, left })
    }

    fn next(&mut self) -> Result<Option<(IngressId, Time, Receipt)>, DecodeError> {
        let Some(left) = self.left.checked_sub(1) else {
            return Ok(None);
        };
        self.left = left;
        entry(&mut self.reader).map(Some)
    }

    /// Checks that nothing comes after the last.
    const fn finish(self) -> Result<(), DecodeError> {
        self.reader.finish()
    }
}

/// Reads an ingress, its expiry and its receipt.
fn entry(reader: &mut Reader<'_>) -> Result<(IngressId, Time, Receipt), DecodeError> {
    let id = IngressId::decode(reader)?;
    let expiry = Time::new(reader.read()?);
    Ok((id, expiry, Receipt::decode(reader)?))
}

/// The receipts on a [`Page`], as its leaf in the state tree holds them:
/// how many, `u32`, and each in order of id, as the module docs say. An
/// encoded receipt takes a third of what it does as a [`Receipt`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct Leaf {
    content: Vec<u8>,
    /// Where in `content` each receipt starts, in order.
    starts: Vec<u32>,
}

impl Leaf {
    /// A page that holds none.
    fn new() -> Self {
        Self {
            content: vec![0; COUNT],
            starts: Vec::new(),
        }
    }

    /// The bytes from `start` on.
    fn from(&self, start: u32) -> Option<&[u8]> {
        self.content.get(usize::try_from(start).ok()?..)
    }

    /// Which of its receipts is that of ingress `id`, or would be.
    fn find(&self, id: IngressId) -> Result<usize, usize> {
        self.starts.binary_search_by(|start| {
            let listed = self.from(*start).and_then(<[u8]>::first_chunk);
            listed.cmp(&Some(id.as_bytes()))
        })
    }

    /// The receipt of ingress `id`, if it holds one.
    fn get(&self, id: IngressId) -> Option<Receipt> {
        let start = self.starts.get(self.find(id).ok()?)?;
        // What it wrote reads back.
        let (_, _, receipt) = entry(&mut Reader::new(self.from(*start)?)).ok()?;
        Some(receipt)
    }

    /// Puts `entry` in, the receipt of ingress `id`, encoded, unless it
    /// holds one of `id` or has no room for it.
    fn put(&mut self, id: IngressId, entry: &[u8]) -> Option<()> {
        let at = self.find(id).err()?;
        let len = u32::try_from(entry.len()).ok()?;
        let end = u32::try_from(self.content.len()).ok()?;
        let _within = end.checked_add(len)?;
        let start = self.starts.get(at).copied().unwrap_or(end);
        let count = u32::try_from(self.starts.len()).ok()?.checked_add(1)?;
        // Pages are many, so what they do not use adds up.
        self.content.reserve_exact(entry.len());
        let from = usize::try_from(start).ok()?;
        drop(self.content.splice(from..from, entry.iter().copied()));
        *self.content.first_chunk_mut()? = count.to_le_bytes();
        for later in self.starts.get_mut(at..)? {
            *later = later.saturating_add(len);
        }
        self.starts.insert(at, start);
        Some(())
    }
}

/// The receipts of one [`Slot`].
#[derive(Debug, Clone, Default)]
struct Filed {
    /// The pages that hold any, by what the ids on each start with.
    leaves: BTreeMap<[u8; 2], Leaf>,
    /// The receipts in the order they came.
    roll: Roll,
    /// How many it could not keep.
    lost: u64,
}

impl Filed {
    /// Keeps the receipt of the ingress `id`, which expires at `expiry`,
    /// if it has none of it yet. One it cannot keep shows at the next
    /// checkpoint.
    fn keep(&mut self, id: IngressId, expiry: Time, receipt: &Receipt) {
        let lost = self.file(id, expiry, receipt).is_err();
        self.lost = self.lost.saturating_add(lost.into());
    }

    /// Files the receipt of the ingress `id`, which expires at `expiry`.
    ///
    /// # Errors
    ///
    /// When it has one of it, or the receipt does not encode.
    fn file(&mut self, id: IngressId, expiry: Time, receipt: &Receipt) -> io::Result<()> {
        let mut entry = Vec::new();
        id.encode(&mut entry)?;
        entry.extend_from_slice(&expiry.get().to_le_bytes());
        receipt.encode(&mut entry)?;
        let leaf = self.leaves.entry(prefix(id)).or_insert_with(Leaf::new);
        let put = leaf.put(id, &entry);
        put.ok_or_else(|| io::Error::other("a second receipt, or no room"))?;
        self.roll.push(&entry);
        Ok(())
    }

    /// The receipt of the ingress `id`, if it holds one.
    fn get(&self, id: IngressId) -> Option<Receipt> {
        self.leaves.get(&prefix(id))?.get(id)
    }

    /// Its chunks, for a checkpoint.
    ///
    /// # Errors
    ///
    /// When it could not keep a receipt.
    fn cut(&mut self) -> io::Result<Vec<Piece>> {
        if self.lost > 0 {
            return Err(io::Error::other("a receipt does not encode"));
        }
        Ok(self.roll.cut())
    }

    /// Takes the receipts of `slot` that `chunk` lists.
    fn read(&mut self, slot: Slot, chunk: &[u8]) -> Result<(), DecodeError> {
        let mut reader = Reader::new(chunk);
        while reader.remaining() > 0 {
            let (id, expiry, receipt) = entry(&mut reader)?;
            if Slot::of(expiry) != slot {
                return Err(DecodeError::Invalid);
            }
            let filed = self.file(id, expiry, &receipt);
            filed.map_err(|_| DecodeError::Invalid)?;
        }
        Ok(())
    }
}

/// Two hold the same receipts, whatever their order: that shows in the
/// chunks, whose hashes name the state.
impl PartialEq for Filed {
    fn eq(&self, other: &Self) -> bool {
        self.leaves == other.leaves
    }
}

impl Eq for Filed {}

/// The ledger's clock, and the receipts of the ingress it applied lately.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Receipts {
    /// The latest time of a decided block.
    now: Time,
    /// The receipts of each slot kept.
    slots: BTreeMap<Slot, Filed>,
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
            let leaves = entry.remove().leaves;
            let pages = leaves.into_keys().map(|prefix| Page { slot, prefix });
            pages.for_each(&mut forgot);
        }
    }

    /// The ledger's clock.
    pub(crate) const fn now(&self) -> Time {
        self.now
    }

    /// What the state tree holds of `page`: the receipts on it. `None`
    /// when there are none.
    pub(crate) fn content(&self, page: Page) -> Option<&[u8]> {
        let leaf = self.slots.get(&page.slot)?.leaves.get(&page.prefix)?;
        Some(&leaf.content)
    }

    /// Every page that holds a receipt, in order.
    pub(crate) fn pages(&self) -> impl Iterator<Item = Page> {
        self.slots.iter().flat_map(|(slot, filed)| {
            let slot = *slot;
            let prefixes = filed.leaves.keys();
            prefixes.map(move |prefix| Page {
                slot,
                prefix: *prefix,
            })
        })
    }

    /// The receipt of ingress `id`, which expires at `expiry`, if it is
    /// kept.
    fn get(&self, id: IngressId, expiry: Time) -> Option<Receipt> {
        self.slots.get(&Slot::of(expiry))?.get(id)
    }

    /// Whether the ingress `id`, which expires at `expiry`, applies now.
    pub(crate) fn admit(&self, id: IngressId, expiry: Time) -> Admission {
        if let Some(receipt) = self.get(id, expiry) {
            return Admission::Seen(receipt);
        }
        if expiry < self.now || expiry > self.now.after(WINDOW) {
            Admission::Untimely
        } else {
            Admission::Fresh
        }
    }

    /// Keeps the receipt of the ingress `id`, which expires at `expiry`
    /// and applied: on the page it names.
    pub(crate) fn keep(&mut self, id: IngressId, expiry: Time, receipt: &Receipt) -> Page {
        let slot = self.slots.entry(Slot::of(expiry)).or_default();
        slot.keep(id, expiry, receipt);
        Page::of(id, expiry)
    }

    /// What became of the ingress `id`, which expires at `expiry`. One
    /// whose expiry the clock reached but did not pass may still apply:
    /// the next block may be no later.
    pub(crate) fn lookup(&self, id: IngressId, expiry: Time) -> Lookup {
        self.get(id, expiry)
            .map_or_else(|| Lookup::absent(expiry, self.now), Lookup::Settled)
    }

    /// Appends the clock and which chunks hold the receipts to `out`, as
    /// the module docs say, and returns the chunks, for a checkpoint:
    /// those an earlier one had are only named.
    ///
    /// # Errors
    ///
    /// When a receipt does not encode.
    pub(crate) fn cut(&mut self, out: &mut Vec<u8>) -> io::Result<Vec<Piece>> {
        out.extend_from_slice(&self.now.get().to_le_bytes());
        put_count(out, self.slots.len())?;
        let mut pieces = Vec::new();
        for (slot, kept) in &mut self.slots {
            let chunks = kept.cut()?;
            out.extend_from_slice(&slot.get().to_le_bytes());
            put_count(out, chunks.len())?;
            pieces.extend(chunks);
        }
        Ok(pieces)
    }

    /// Reads what [`Receipts::cut`] wrote, the chunks from `chunks`. The
    /// next checkpoint hands them over again: whoever reads them may have
    /// no store with them.
    pub(crate) fn decode<'a>(
        reader: &mut Reader<'_>,
        chunks: &mut impl Iterator<Item = &'a [u8]>,
    ) -> Result<Self, DecodeError> {
        let mut receipts = Self {
            now: Time::new(reader.read()?),
            ..Self::new()
        };
        for _ in 0..reader.read::<u32>()? {
            let slot = Slot(reader.read()?);
            let mut kept = Filed::default();
            for _ in 0..reader.read::<u32>()? {
                kept.read(slot, chunks.next().ok_or(DecodeError::Truncated)?)?;
            }
            if receipts.slots.insert(slot, kept).is_some() {
                return Err(DecodeError::Invalid);
            }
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

    use super::{
        Admission, Entries, KEPT, LIFETIME, Lookup, Page, Receipt, Receipts, SLOT, WINDOW,
    };
    use crate::fixture;
    use crate::order::Ingress;
    use crate::order::IngressId;
    use crate::replica::pieces::{Piece, Roll};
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

    fn keep(receipts: &mut Receipts, ingress: &Ingress, receipt: &Receipt) {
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
    fn a_page_s_leaf_lists_each_receipt_on_it() {
        let id = |last: u8| {
            let mut bytes = [4; 32];
            bytes[31] = last;
            IngressId::new(bytes)
        };
        let mut receipts = Receipts::new();
        let page = receipts.keep(id(1), Time::new(5), &Receipt::Unapplied);
        let _same = receipts.keep(id(2), Time::new(6), &Receipt::Forbidden);
        let content = receipts.content(page).unwrap();
        assert_eq!(
            Receipt::on_page(content, id(1)),
            Ok(Some(Receipt::Unapplied)),
            "one"
        );
        assert_eq!(
            Receipt::on_page(content, id(2)),
            Ok(Some(Receipt::Forbidden)),
            "the other"
        );
        assert_eq!(Receipt::on_page(content, id(3)), Ok(None), "not on it");
        assert!(
            Receipt::on_page(&content[..content.len() - 1], id(1)).is_err(),
            "cut short"
        );
        assert!(
            Receipt::on_page(&[content, &[0]].concat(), id(1)).is_err(),
            "too long"
        );
        assert_eq!(Receipts::new().content(page), None, "an empty page");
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
        keep(&mut receipts, &ingress(10, 0), &committed(1));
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
    fn receipts_are_alike_whatever_order_they_came_in() {
        let (one, two) = (ingress(10, 0), ingress(10, 1));
        let filed = |order: [(&Ingress, u64); 2]| {
            let mut receipts = at(5);
            for (ingress, version) in order {
                keep(&mut receipts, ingress, &committed(version));
            }
            receipts
        };
        let kept = filed([(&one, 1), (&two, 2)]);
        assert_eq!(kept, filed([(&two, 2), (&one, 1)]), "another order");
        assert_ne!(kept, filed([(&one, 1), (&two, 3)]), "another outcome");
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
        keep(&mut held, &ingress(10, 0), &committed(1));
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
        keep(&mut receipts, &ingress(10, 0), &committed(1));
        keep(&mut receipts, &ingress(20, 0), &committed(2));
        keep(&mut receipts, &ingress(next, 0), &committed(3));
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
        let page = receipts.keep(id(2, 9), Time::new(5), &committed(1));
        let same = receipts.keep(id(2, 3), Time::new(6), &committed(2));
        let other_prefix = receipts.keep(id(0x12, 0), Time::new(5), &committed(3));
        let low_bits = receipts.keep(id(3, 1), Time::new(7), &committed(5));
        let other_slot = receipts.keep(id(2, 1), Time::new(nanos(SLOT)), &committed(4));
        assert_eq!(page, same, "the same slot and prefix");
        assert_eq!(page, low_bits, "the first twelve bits count");
        assert_ne!(page, other_prefix, "another prefix");
        assert_ne!(page, other_slot, "another slot");
        let mut entries = Entries::of(receipts.content(page).unwrap()).unwrap();
        let first = (id(2, 3), Time::new(6), committed(2));
        let second = (id(2, 9), Time::new(5), committed(1));
        assert_eq!(entries.next(), Ok(Some(first)), "in order of id");
        assert_eq!(entries.next(), Ok(Some(second)));
        let third = (id(3, 1), Time::new(7), committed(5));
        assert_eq!(entries.next(), Ok(Some(third)));
        assert_eq!(entries.next(), Ok(None));
        let last = receipts.lookup(id(2, 9), Time::new(5));
        assert_eq!(last, Lookup::Settled(committed(1)), "past the first");
        let all: Vec<Page> = receipts.pages().collect();
        assert_eq!(all, [page, other_prefix, other_slot], "by slot, then id");
    }

    /// What `receipts` encode as: what goes with the replica's own, and
    /// the chunks, of receipts no checkpoint had yet.
    fn encoded(receipts: &mut Receipts) -> (Vec<u8>, Vec<Vec<u8>>) {
        let mut own = Vec::new();
        let pieces = receipts.cut(&mut own).unwrap();
        let chunks = pieces.into_iter().map(|piece| match piece {
            Piece::Fresh(_, bytes) => bytes,
            Piece::Kept(_) => panic!("a checkpoint had it"),
        });
        (own, chunks.collect())
    }

    fn decoded(own: &[u8], chunks: &[Vec<u8>]) -> Result<Receipts, DecodeError> {
        let mut reader = Reader::new(own);
        let mut chunks = chunks.iter().map(Vec::as_slice);
        let receipts = Receipts::decode(&mut reader, &mut chunks)?;
        reader.finish()?;
        // All of them.
        chunks
            .next()
            .map_or(Ok(receipts), |_| Err(DecodeError::Invalid))
    }

    #[test]
    fn a_checkpoint_hands_over_only_the_receipts_that_came_since_the_last() {
        let mut receipts = at(0);
        let (first, second) = (Time::new(1), Time::new(nanos(SLOT)));
        // Each takes 41 bytes: the id, the expiry and a tag.
        let filled = (0_u32..).take(Roll::FULL.div_ceil(41) + 1);
        for number in filled {
            let mut id = [0; 32];
            // The later ones come first in order of id.
            id[..4].copy_from_slice(&(!number).to_be_bytes());
            let _page = receipts.keep(IngressId::new(id), first, &Receipt::Unapplied);
        }
        let mut own = Vec::new();
        let before = receipts.cut(&mut own).unwrap();
        assert_eq!(before.len(), 2, "a full chunk and one of a receipt");
        let _page = receipts.keep(IngressId::new([1; 32]), second, &Receipt::Forbidden);
        let mut later = Vec::new();
        let after = receipts.cut(&mut later).unwrap();
        assert_eq!(after.len(), 3);
        assert_eq!(after[0], Piece::Kept(before[0].hash()));
        assert_eq!(after[1], before[1]);
        // Who reads them cuts them alike.
        let chunks: Vec<Vec<u8>> = [&before[0], &after[1], &after[2]]
            .into_iter()
            .filter_map(|piece| match piece {
                Piece::Fresh(_, bytes) => Some(bytes.clone()),
                Piece::Kept(_) => None,
            })
            .collect();
        let mut read = decoded(&later, &chunks).unwrap();
        assert_eq!(read, receipts);
        assert_eq!(encoded(&mut read), (later, chunks));
    }

    #[test]
    fn a_receipt_it_cannot_keep_shows_at_the_next_checkpoint() {
        let mut receipts = at(0);
        keep(&mut receipts, &ingress(10, 0), &committed(1));
        assert!(receipts.cut(&mut Vec::new()).is_ok());
        keep(&mut receipts, &ingress(10, 0), &committed(2));
        let kept = receipts.lookup(ingress(10, 0).id(), Time::new(10));
        assert_eq!(kept, Lookup::Settled(committed(1)), "the first stays");
        assert!(receipts.cut(&mut Vec::new()).is_err());
    }

    #[test]
    fn receipts_listed_twice_or_out_of_their_slot_are_refused() {
        let mut receipts = at(0);
        keep(&mut receipts, &ingress(10, 0), &Receipt::Unapplied);
        let (own, chunks) = encoded(&mut receipts);
        let [chunk] = chunks.as_slice() else {
            panic!("one chunk");
        };
        let refused = |with: &[u8], of: Vec<u8>| decoded(with, &[of]).unwrap_err();
        let twice = [chunk.as_slice(), chunk].concat();
        assert_eq!(refused(&own, twice), DecodeError::Invalid, "one id twice");
        let mut tagged = chunk.clone();
        *tagged.last_mut().unwrap() = 7;
        assert_eq!(refused(&own, tagged), DecodeError::Tag(7), "unknown");
        // The slot's number follows the clock and the count.
        let mut other = own.clone();
        other[12] = 1;
        assert_eq!(refused(&other, chunk.clone()), DecodeError::Invalid);
        assert_eq!(decoded(&own, &[]), Err(DecodeError::Truncated));
        let mut again = own.clone();
        again[8] = 2;
        again.extend_from_slice(&own[12..]);
        let both = [chunk.clone(), chunk.clone()];
        assert_eq!(decoded(&again, &both), Err(DecodeError::Invalid));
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
                keep(&mut receipts, &ingress(expiry, nonce), &receipt);
            }
            let (own, chunks) = encoded(&mut receipts);
            prop_assert_eq!(decoded(&own, &chunks), Ok(receipts));
        }

        #[test]
        fn decoding_never_panics(
            own in proptest::collection::vec(any::<u8>(), 0..64),
            chunk in proptest::collection::vec(any::<u8>(), 0..256),
        ) {
            let mut chunks = std::iter::repeat_n(chunk.as_slice(), 8);
            let _decoded = Receipts::decode(&mut Reader::new(&own), &mut chunks);
        }
    }
}
