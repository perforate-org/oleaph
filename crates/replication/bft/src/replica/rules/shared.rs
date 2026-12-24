//! The rules of a shard that many namespaces share: each writes its own
//! keys alone, and only those it names may write them.
//!
//! What the shard knows of a tenant is its [`Tenancy`], which it keeps with
//! the tenant's keys, so that it goes where they go.
//! `specs/tenants/tenants.qnt` models them.

pub use self::errand::Errand;

mod errand;

use std::collections::BTreeSet;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::Principal;
use oleaph_storage::tenant::Tenant;
use oleaph_storage::{Command, FieldedState};

use super::{Disallowed, Rules};
use crate::rejection::{Faulty as _, Undone};
use crate::wire::{put_count, put_principal, read_count, read_principal};

/// What a shard keeps of one of the namespaces that share it.
///
/// It encodes as the count of its writers, `u32`, then each, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tenancy {
    writers: BTreeSet<Principal>,
}

impl Tenancy {
    /// The tenancy of a namespace that `writers` alone may write to.
    #[must_use]
    pub fn new(writers: impl IntoIterator<Item = Principal>) -> Self {
        Self {
            writers: writers.into_iter().collect(),
        }
    }

    /// Who may write to it, in order.
    pub fn writers(&self) -> impl Iterator<Item = Principal> + '_ {
        self.writers.iter().copied()
    }

    /// What `kv` keeps of `tenant`; `None` when it is not on the shard.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or holds something else in its place.
    pub fn of(kv: &FieldedState, tenant: Tenant) -> Result<Option<Self>, Undone<Disallowed>> {
        let Some(record) = kv.get(&tenant.record()).faulty()? else {
            return Ok(None);
        };
        let mut reader = Reader::new(&record);
        Self::decode(&mut reader)
            .and_then(|tenancy| reader.finish().map(|()| Some(tenancy)))
            .map_err(|_| Disallowed::new(format_args!("the record of {tenant} is garbled")).into())
    }

    /// Writes it as its record holds it.
    ///
    /// # Errors
    ///
    /// When `out` fails, or it has more writers than a `u32` counts.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.writers.len())?;
        self.writers()
            .try_for_each(|writer| put_principal(out, writer))
    }

    /// Reads what [`Tenancy::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes end early, a writer does not parse, or they are not in
    /// order, each once.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut writers = BTreeSet::new();
        for _ in 0..read_count(reader)? {
            let writer = read_principal(reader)?;
            if writers.last().is_some_and(|last| *last >= writer) {
                return Err(DecodeError::Invalid);
            }
            let _new = writers.insert(writer);
        }
        Ok(Self { writers })
    }
}

/// The rules of a shard that many namespaces share.
///
/// A command is a [`Command`] as it encodes, and reads and writes the keys
/// of one [`Tenant`] alone, under the keys the shard holds them by: so its
/// signature covers which tenant it is for, and it does nothing to another.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Shared;

impl Rules for Shared {
    fn read(
        &self,
        kv: &FieldedState,
        sender: Principal,
        command: &[u8],
    ) -> Result<Command, Undone<Disallowed>> {
        let command = Command::decode(command)
            .map_err(|error| Disallowed::new(format_args!("no command: {error}")))?;
        let tenant = Tenant::of(&command)
            .ok_or_else(|| Disallowed::new("it is not of the keys of one namespace"))?;
        let tenancy = Tenancy::of(kv, tenant)?
            .ok_or_else(|| Disallowed::new(format_args!("{tenant} is not on the shard")))?;
        if !tenancy.writers.contains(&sender) {
            return Err(Disallowed::new(format_args!("{sender} may not write to {tenant}")).into());
        }
        Ok(command)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_codec::Reader;
    use oleaph_crypto::Principal;
    use oleaph_shard::ShardState;
    use oleaph_storage::tenant::Tenant;
    use oleaph_storage::{Command, FieldedState, Version, WriteBatch};
    use proptest::prelude::*;

    use super::{Shared, Tenancy};
    use crate::fixture::{Tick, caller, ingress, order, vouchers};
    use crate::rejection::Undone;
    use crate::replica::{Ledger, Rules as _, Settled};
    use crate::view::Time;

    const SHOP: Tenant = Tenant::new(7);
    const GAME: Tenant = Tenant::new(8);

    fn principal(name: &str) -> Principal {
        Principal::from_bytes(name.as_bytes()).unwrap()
    }

    fn encoded(tenancy: &Tenancy) -> Vec<u8> {
        let mut out = Vec::new();
        tenancy.encode(&mut out).unwrap();
        out
    }

    /// A shard that `SHOP`, which ann writes to, and `GAME`, which bob
    /// does, share.
    fn shard() -> FieldedState {
        let of = |name| encoded(&Tenancy::new([principal(name)]));
        let records = WriteBatch::new()
            .put(SHOP.record(), of("ann"))
            .put(GAME.record(), of("bob"));
        let mut kv = FieldedState::default();
        let _outcome = kv.apply(Version::new(1), Command::Kv(records)).unwrap();
        kv
    }

    /// Why the shard refuses a write of `key` by `name`; nothing when it
    /// takes it as it is.
    fn refusal(kv: &FieldedState, name: &str, key: Vec<u8>) -> String {
        let command = Command::Kv(WriteBatch::new().put(key, "v"));
        let bytes = command.clone().encode().unwrap().payload().to_vec();
        match Shared.read(kv, principal(name), &bytes) {
            Ok(read) => {
                assert_eq!(read, command, "as it is");
                String::new()
            }
            Err(Undone::Refused(why)) => why.to_string(),
            Err(Undone::Fault(fault)) => panic!("{fault}"),
        }
    }

    #[test]
    fn a_tenants_writers_write_to_it_alone() {
        let kv = shard();
        assert_eq!(refusal(&kv, "ann", SHOP.key(b"a")), "", "her own");
        assert_eq!(refusal(&kv, "bob", GAME.key(b"a")), "", "his own");
        for name in ["bob", "eve"] {
            let refused = refusal(&kv, name, SHOP.key(b"a"));
            assert!(refused.contains("may not write to t7"), "{refused}");
        }
    }

    #[test]
    fn no_one_writes_what_is_the_shards() {
        let kv = shard();
        for key in [SHOP.record(), SHOP.fence(), b"plain".to_vec()] {
            let refused = refusal(&kv, "ann", key);
            assert!(refused.contains("keys of one namespace"), "{refused}");
        }
        let tick = Command::Tick.encode().unwrap().payload().to_vec();
        assert!(Shared.read(&kv, principal("ann"), &tick).is_err(), "tick");
        assert!(Shared.read(&kv, principal("ann"), b"?").is_err(), "garbled");
    }

    #[test]
    fn no_one_writes_to_a_namespace_that_is_not_there() {
        let refused = refusal(&shard(), "ann", Tenant::new(9).key(b"a"));
        assert!(refused.contains("t9 is not on the shard"), "{refused}");
    }

    #[test]
    fn a_garbled_record_lets_no_one_write() {
        let mut kv = shard();
        let mut long = encoded(&Tenancy::new([principal("ann")]));
        long.push(0);
        let batch = WriteBatch::new().put(SHOP.record(), long);
        let _outcome = kv.apply(Version::new(2), Command::Kv(batch)).unwrap();
        let refused = refusal(&kv, "ann", SHOP.key(b"a"));
        assert!(refused.contains("garbled"), "{refused}");
    }

    #[test]
    fn writers_out_of_order_or_twice_do_not_decode() {
        let [ann, bob] = ["ann", "bob"].map(|name| encoded(&Tenancy::new([principal(name)])));
        // The count, then a writer each.
        for pair in [[&bob, &ann], [&ann, &ann]] {
            let writers = pair.map(|one| &one[4..]).concat();
            let bytes = [2_u32.to_le_bytes().as_slice(), &writers].concat();
            assert!(Tenancy::decode(&mut Reader::new(&bytes)).is_err());
        }
    }

    #[test]
    fn a_ledger_applies_only_what_the_tenants_writer_signed() {
        let caller = Principal::of(&caller().verifying_key());
        let records = WriteBatch::new()
            .put(SHOP.record(), encoded(&Tenancy::new([caller])))
            .put(GAME.record(), encoded(&Tenancy::new([principal("bob")])));
        let mut state = ShardState::default();
        let _applied = state.apply(Version::new(1), Command::Kv(records)).unwrap();
        let mut ledger = Ledger::new(state).ruled(Arc::new(Shared));
        let write = |tenant: Tenant| {
            let batch = WriteBatch::new().put(tenant.key(b"a"), "v");
            let command = Command::Kv(batch).encode().unwrap();
            order(&ingress(5, 0, command.payload().to_vec()))
        };
        let block = Tick::at(Time::ZERO, vec![write(SHOP), write(GAME)]);
        let settled = ledger.apply(&block, &vouchers());
        assert!(
            matches!(
                settled.as_slice(),
                [Settled::Applied(_), Settled::Disallowed(_)]
            ),
            "{settled:?}"
        );
        let held = |tenant: Tenant| ledger.kv().get(&tenant.key(b"a")).unwrap().is_some();
        assert_eq!((held(SHOP), held(GAME)), (true, false), "applied");
    }

    proptest! {
        #[test]
        fn a_tenancy_round_trips(names in prop::collection::vec("[a-z]{0,29}", 0..5)) {
            let tenancy = Tenancy::new(names.iter().map(|name| principal(name)));
            let bytes = encoded(&tenancy);
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Tenancy::decode(&mut reader).unwrap(), tenancy);
            prop_assert!(reader.finish().is_ok());
        }
    }
}
