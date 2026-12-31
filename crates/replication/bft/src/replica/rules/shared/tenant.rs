//! The keys of the spaces that share one shard: every key of a tenant,
//! as such a space is called there, starts with its number.
//!
//! ```text
//! number, 8 bytes, high first | 0x00          its record
//! number, 8 bytes, high first | 0x01 | key    a key of its own
//! number, 8 bytes, high first | 0x02          its fence
//! number, 8 bytes, high first | 0x03 | place  a change of its trail
//! 0x00                                        how many errands the shard ran
//! 0x01                                        what they used past their shares
//! 0x02                                        those on their way to the shard
//! 0x03                                        those that ended there
//! 0x04                                        those that leave it
//! 0x05, 0x06                                  when their timers are due
//! 0x07                                        those that wait for the web
//! 0x08                                        those that CI services publish to
//! ```
//!
//! The number is as long for every tenant, so the keys of one lie next to
//! each other in their own order, apart from every other's. The record and
//! the fence are the shard's, which no tenant reads or writes. They lie on
//! either side of the tenant's keys: a proof that a key is missing, or that
//! a range is whole, shows the keys on both sides of it, and so shows the
//! tenant nothing of its neighbours. Past the fence of one that leaves the
//! shard lies its [trail](super::Leaving), which goes with it.
//!
//! ```
//! use oleaph_bft::Tenant;
//!
//! let shop = Tenant::new(7);
//! let key = shop.key(b"apple");
//! assert!(shop.keys().contains(&key));
//! assert!(!Tenant::new(8).keys().contains(&key));
//! assert_eq!(Tenant::split(&key), Some((shop, b"apple".as_slice())));
//! assert_eq!(Tenant::split(&shop.record()), None);
//! ```

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::ops::Bound;

use oleaph_storage::{Command, End, FieldedState, Prefix, Span, Spans};

use super::Reaps;

/// The key of how many errands the shard ran, before every tenant's.
pub(super) const ERRANDS_RAN: &[u8] = &[0x00];

/// The key of what the tenants used past their shares. It lies between two
/// tenants, in the keys of neither.
pub(super) const SPARE_USED: &[u8] = &[0x01];

/// The key of which tenants are on their way to the shard, in the keys of none
/// as well.
pub(super) const AWAITED_HERE: &[u8] = &[0x02];

/// The key of which tenants ended there, in the keys of none as well.
pub(super) const ENDED_HERE: &[u8] = &[0x03];

/// The key of which tenants leave the shard, in the keys of none as well.
pub(super) const LEAVING_HERE: &[u8] = &[0x04];

/// The bytes of a tenant's number, which its keys start with.
const NUMBER: usize = 8;

/// Follows the number in the key of the tenant's record: below [`OWN`].
const RECORD: u8 = 0x00;

/// Follows [`RECORD`] in the key of what the tenant goes by, which so lies
/// before every one of its own.
const NAME: u8 = 0x00;

/// Follows the number in every key of the tenant's own.
const OWN: u8 = 0x01;

/// Follows the number in the key of the tenant's fence: above [`OWN`].
const FENCE: u8 = 0x02;

/// Follows the number in the key of a change of the tenant's trail, before the
/// change's place there: above [`FENCE`].
const TRAIL: u8 = 0x03;

/// A space on a shard that many share, by the number its keys start
/// with there. No two spaces ever have the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tenant(u64);

impl Tenant {
    /// The tenant with this number.
    #[must_use]
    pub const fn new(number: u64) -> Self {
        Self(number)
    }

    /// Its number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The key of its record, which the shard keeps: who may write to it,
    /// and what it may use.
    #[must_use]
    pub fn record(self) -> Vec<u8> {
        self.start(RECORD)
    }

    /// The tenant whose [`Tenant::record`] `key` is.
    pub(super) fn recorded(key: &[u8]) -> Option<Self> {
        let (number, rest) = key.split_first_chunk::<NUMBER>()?;
        (rest == [RECORD]).then(|| Self(u64::from_be_bytes(*number)))
    }

    /// The key of what it goes by, which the shard keeps: whoever signs a
    /// request to an app of it signs it for that.
    #[must_use]
    pub fn name(self) -> Vec<u8> {
        [self.record(), vec![NAME]].concat()
    }

    /// What it goes by, as `kv` says, if that can be read.
    pub(in crate::replica::rules) fn named(self, kv: &FieldedState) -> Option<Cow<'_, str>> {
        Some(match kv.get(&self.name()).ok()?? {
            Cow::Borrowed(name) => Cow::Borrowed(str::from_utf8(name).ok()?),
            Cow::Owned(name) => Cow::Owned(String::from_utf8(name).ok()?),
        })
    }

    /// The key past all of its own, which the shard keeps.
    #[must_use]
    pub fn fence(self) -> Vec<u8> {
        self.start(FENCE)
    }

    /// The key of the change at `place` of its trail, high byte first, so that
    /// they lie in their order.
    pub(super) fn trail(self, place: u64) -> Vec<u8> {
        [self.start(TRAIL).as_slice(), &place.to_be_bytes()].concat()
    }

    /// The place in its trail of the change whose key is `key`, if it is one.
    pub(super) fn trailed(self, key: &[u8]) -> Option<u64> {
        let place = key.strip_prefix(self.start(TRAIL).as_slice())?;
        Some(u64::from_be_bytes(place.try_into().ok()?))
    }

    /// The end of all the shard holds of it.
    pub(super) fn end(self) -> End {
        End::past_prefix(&self.0.to_be_bytes())
    }

    /// The key the shard holds its `key` under.
    #[must_use]
    pub fn key(self, key: &[u8]) -> Vec<u8> {
        self.prefix().key(key)
    }

    /// What each of its keys starts with there: with it, what a tenant asks
    /// of its own keys is what the shard is asked, and back.
    #[must_use]
    pub fn prefix(self) -> Prefix {
        Prefix::new(self.start(OWN))
    }

    /// The tenant whose [`Tenant::prefix`] `area` is.
    #[must_use]
    pub fn placed(area: &Prefix) -> Option<Self> {
        let first = area.key(&[]);
        let (tenant, own) = Self::split(&first)?;
        own.is_empty().then_some(tenant)
    }

    /// The keys of its own, as the shard holds them: neither its record nor
    /// its fence.
    #[must_use]
    pub fn keys(self) -> Spans {
        self.between(OWN, End::Before(self.fence()))
    }

    /// Everything the shard holds of it, from its record to its fence, and its
    /// trail if it leaves: what goes when it is erased.
    #[must_use]
    pub fn all(self) -> Spans {
        self.between(RECORD, self.end())
    }

    /// The tenant whose own `key` is, and that key as the tenant knows it;
    /// `None` for a record, a fence, or no tenant's key.
    #[must_use]
    pub fn split(key: &[u8]) -> Option<(Self, &[u8])> {
        let (number, rest) = key.split_first_chunk::<NUMBER>()?;
        let (&OWN, own) = rest.split_first()? else {
            return None;
        };
        Some((Self(u64::from_be_bytes(*number)), own))
    }

    /// The tenant whose keys start as `key` does, whether that is its own, its
    /// record or its fence.
    pub(super) fn whose(key: &[u8]) -> Option<Self> {
        let number = key.first_chunk::<NUMBER>()?;
        Some(Self(u64::from_be_bytes(*number)))
    }

    /// The tenant that holds all of `span`: its own keys, its record or its
    /// fence.
    pub(super) fn spanning(span: &Span) -> Option<Self> {
        let tenant = Self::whose(span.start())?;
        let (first, end) = (Bound::Included(span.start()), span.end().bound());
        tenant.all().holds(first, end).then_some(tenant)
    }

    /// The command that brings a shard the next chunk of it, on its way
    /// there, with a proof of that chunk: its number, `u64`.
    #[must_use]
    pub fn landing(self) -> Vec<u8> {
        self.0.to_le_bytes().to_vec()
    }

    /// The tenant whose [`Tenant::landing`] `command` is.
    pub(super) fn landed(command: &[u8]) -> Option<Self> {
        let number = <[u8; NUMBER]>::try_from(command).ok()?;
        Some(Self(u64::from_le_bytes(number)))
    }

    /// The tenant whose own keys `command` reads and writes, and no others, or
    /// whose apps it calls or changes: `None` when it reaches past them, or is
    /// none a tenant may give.
    ///
    /// An app of the shard's own, a graph partition and a transaction across
    /// shards belong to the whole shard.
    #[must_use]
    pub fn of(command: &Command) -> Option<Self> {
        match command {
            Command::Kv(batch) => Self::holding(batch.ops().first()?.key(), |own| batch.fits(own)),
            Command::Txn(transaction) => {
                Self::holding(transaction.first_key()?, |own| transaction.fits(own))
            }
            Command::Script(script) => Self::holding(script.keys().next()?, |own| script.fits(own)),
            Command::Install(_) => Self::placed(command.place()?),
            Command::Call(call) => {
                let tenant = Self::placed(call.place()?)?;
                let own = tenant.keys();
                let mut spans = call.spans();
                let fits =
                    |span: Span| own.holds(Bound::Included(span.start()), span.end().bound());
                spans.all(fits).then_some(tenant)
            }
            Command::Mailed(mailed) => Self::split(mailed.home()).map(|(tenant, _own)| tenant),
            Command::Prepare(_)
            | Command::Ahead(_)
            | Command::Decide(_)
            | Command::Collect(_)
            | Command::Outcalled(_)
            | Command::Graph(_)
            | Command::Hand(_)
            | Command::Tick
            | _ => None,
        }
    }

    /// The tenants whose own keys `command` reaches, if it only [removes
    /// values that expired](Reaps): those of any number of them. `None` when it
    /// does anything else, or reaches past them.
    pub(super) fn reaped(command: &Command) -> Option<BTreeSet<Self>> {
        let Command::Script(script) = command else {
            return None;
        };
        let whose = |key| Self::split(key).map(|(tenant, _own)| tenant);
        let tenants = || script.keys().map(whose).collect();
        Reaps::are(command).then(tenants).flatten()
    }

    /// The tenant whose own `key` is, if what reaches `key` `fits` in its
    /// keys.
    fn holding(key: &[u8], fits: impl FnOnce(&Spans) -> bool) -> Option<Self> {
        let (tenant, _own) = Self::split(key)?;
        fits(&tenant.keys()).then_some(tenant)
    }

    /// Its number, and `part`.
    fn start(self, part: u8) -> Vec<u8> {
        let mut out = self.0.to_be_bytes().to_vec();
        out.push(part);
        out
    }

    /// Its keys from the first of `part` to `end`, which is past them all.
    fn between(self, part: u8, end: End) -> Spans {
        let span = Span::new(self.start(part), end);
        span.map_or_else(Spans::default, Spans::from)
    }
}

impl fmt::Display for Tenant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "t{}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::Tenant;
    use oleaph_shard::SpaceId;
    use oleaph_storage::{
        Command, Deadline, Draft, Finished, Prefix, Primary, Script, Spans, TxnId, Version, When,
        Whole, WriteBatch,
    };

    const SHOP: Tenant = Tenant::new(7);
    const NEXT: Tenant = Tenant::new(8);

    /// What a write of `keys` is.
    fn write(keys: &[Vec<u8>]) -> Command {
        let batch = keys.iter().fold(WriteBatch::new(), |batch, key| {
            batch.put(key.as_slice(), "v")
        });
        Command::Kv(batch)
    }

    #[test]
    fn a_tenants_keys_lie_between_its_record_and_its_fence() {
        assert_eq!(SHOP.record(), [0, 0, 0, 0, 0, 0, 0, 7, 0], "record");
        assert_eq!(SHOP.key(b"k"), [0, 0, 0, 0, 0, 0, 0, 7, 1, b'k'], "key");
        assert_eq!(SHOP.fence(), [0, 0, 0, 0, 0, 0, 0, 7, 2], "fence");
        assert!(super::ERRANDS_RAN < Tenant::new(0).record().as_slice());
        let around = [u64::MAX >> 8, 1 << 56].map(|number| Tenant::new(number).all());
        for tenant in around {
            assert!(!tenant.contains(super::SPARE_USED), "{tenant:?}");
        }
        assert_eq!(SHOP.to_string(), "t7", "shown");
        assert_eq!(SHOP.get(), 7, "raw");
    }

    #[test]
    fn the_last_tenant_has_keys_as_any_other() {
        let last = Tenant::new(u64::MAX);
        assert!(last.keys().contains(&last.key(&[0xFF; 9])), "its keys");
        assert!(!last.keys().contains(&last.fence()), "but its fence");
        assert!(last.all().contains(&last.fence()), "all of it");
    }

    #[test]
    fn a_write_is_of_the_tenant_whose_keys_alone_it_reaches() {
        let own = [SHOP.key(b"a"), SHOP.key(b"")];
        assert_eq!(Tenant::of(&write(&own)), Some(SHOP), "its own");
        for (other, alone, what) in [
            (NEXT.key(b"a"), Some(NEXT), "a neighbour's"),
            (SHOP.record(), None, "its record"),
            (SHOP.fence(), None, "its fence"),
            (b"plain".to_vec(), None, "no tenant's"),
        ] {
            let after = [SHOP.key(b"a"), other.clone()];
            assert_eq!(Tenant::of(&write(&after)), None, "{what}, after");
            assert_eq!(Tenant::of(&write(&[other])), alone, "{what}, alone");
        }
        assert_eq!(Tenant::of(&write(&[])), None, "nothing");
    }

    #[test]
    fn a_script_is_of_the_tenant_whose_keys_alone_it_reaches() {
        let script = Script::new().put(SHOP.key(b"a"), "v", When::Always);
        let reads = |key: Vec<u8>| Command::Script(script.clone().get(key));
        assert_eq!(Tenant::of(&reads(SHOP.key(b"b"))), Some(SHOP), "its own");
        assert_eq!(Tenant::of(&reads(NEXT.key(b"b"))), None, "a neighbour's");
    }

    #[test]
    fn a_transaction_is_of_the_tenant_whose_keys_alone_it_reaches() {
        let read = |key: Vec<u8>| {
            let mut draft = Draft::new(Version::ZERO);
            draft.note_read(&key);
            draft.put(SHOP.key(b"a"), "v");
            let Finished::Writes(transaction) = draft.finish() else {
                panic!("it writes");
            };
            Command::Txn(transaction)
        };
        assert_eq!(Tenant::of(&read(SHOP.key(b"b"))), Some(SHOP), "its own");
        assert_eq!(Tenant::of(&read(NEXT.key(b"b"))), None, "a neighbour's");
        assert_eq!(Tenant::of(&read(SHOP.record())), None, "its record");
    }

    #[test]
    fn a_transaction_that_only_reads_is_of_the_tenant_whose_keys_it_reads() {
        let read = |keys: &[Vec<u8>]| {
            let mut draft = Draft::new(Version::ZERO);
            for key in keys {
                draft.note_read(key);
            }
            let part = draft.into_part(SpaceId::DEFAULT);
            let primary = Primary::new(SpaceId::DEFAULT, "a");
            let whole = Whole::new(TxnId::new(1), primary, Deadline::from_millis(9), part);
            // As one that shares a shard would send it, its keys as they are.
            Command::Whole(whole.unwrap().unwrap()).under(&Prefix::new(""))
        };
        let of = |keys: &[Vec<u8>]| Tenant::of(&read(keys).unwrap());
        assert_eq!(of(&[SHOP.key(b"a"), SHOP.key(b"b")]), Some(SHOP));
        assert_eq!(of(&[SHOP.key(b"a"), NEXT.key(b"b")]), None, "another's");
        assert_eq!(of(&[]), None, "nothing");
    }

    #[test]
    fn what_belongs_to_the_whole_shard_is_no_tenants() {
        assert_eq!(Tenant::of(&Command::Tick), None);
    }

    proptest! {
        #[test]
        fn a_key_splits_into_the_tenant_and_its_own(number: u64, key: Vec<u8>) {
            let tenant = Tenant::new(number);
            let held = tenant.key(&key);
            prop_assert_eq!(Tenant::split(&held), Some((tenant, key.as_slice())));
            prop_assert!(tenant.keys().contains(&held));
            prop_assert!(tenant.record() < held && held < tenant.fence());
        }

        #[test]
        fn a_tenants_keys_keep_their_order(number: u64, one: Vec<u8>, other: Vec<u8>) {
            let tenant = Tenant::new(number);
            prop_assert_eq!(one.cmp(&other), tenant.key(&one).cmp(&tenant.key(&other)));
        }

        #[test]
        fn tenants_hold_nothing_of_each_other(one: u64, other: u64, key: Vec<u8>) {
            prop_assume!(one != other);
            let [one, other] = [one, other].map(Tenant::new);
            for held in [one.record(), one.key(&key), one.fence()] {
                prop_assert!(one.all().contains(&held));
                prop_assert!(!other.all().contains(&held));
            }
            prop_assert_eq!(one.all().within(&other.all()), Spans::default());
        }

        #[test]
        fn what_splits_is_among_the_tenants_keys_and_nothing_else(key: Vec<u8>, number: u64) {
            let tenant = Tenant::new(number);
            let its = Tenant::split(&key).is_some_and(|(of, _)| of == tenant);
            prop_assert_eq!(tenant.keys().contains(&key), its);
        }
    }
}
