//! A ledger of a shard that namespaces share, which applies their commands
//! together, beside one that applies each as it comes.

use std::sync::Arc;

use oleaph_crypto::Principal;
use oleaph_shard::{ShardId, ShardState};
use oleaph_storage::{Command, End, Script, Span, Version, WriteBatch};

use super::super::{Becomes, Grounds};
use crate::fixture::{Tick, caller, order, vouchers};
use crate::order::{Asked, Ingress, Nonce};
use crate::replica::fixture::vouched;
use crate::replica::{Ledger, Residence, Rules, Settled, Shared, Sight, Tenancy, Tenant};
use crate::view::Time;

/// Whose writer signs what comes.
const SHOP: Tenant = Tenant::new(7);
/// Which someone else writes to.
const GAME: Tenant = Tenant::new(8);

fn sender() -> Principal {
    Principal::of(&caller().verifying_key())
}

/// A shard that `SHOP` and `GAME` share.
fn ledger() -> Ledger {
    let other = Principal::from_bytes(b"bob").unwrap();
    let owners = [(SHOP, sender()), (GAME, other)];
    let records = owners
        .into_iter()
        .fold(WriteBatch::new(), |batch, (tenant, writer)| {
            let opened = Residence::opened(Tenancy::new([writer]));
            opened.put(tenant, batch).unwrap()
        });
    let mut state = ShardState::default();
    let _applied = state.apply(Version::new(1), Command::Kv(records)).unwrap();
    Ledger::new(state).ruled(Arc::new(Shared::new(ShardId::new(2))))
}

fn ingress(nonce: u8, command: &Command) -> Ingress {
    let bytes = command.clone().encode().unwrap().payload().to_vec();
    Ingress::new(Time::new(9), Nonce::new([nonce; 16]), sender(), bytes)
}

fn put(tenant: Tenant, key: &[u8]) -> Command {
    Command::Kv(WriteBatch::new().put(tenant.key(key), "v"))
}

#[test]
fn a_namespaces_commands_of_its_keys_gather() {
    let gathers = |command: &Command, grounds: &Grounds| {
        let ingress = ingress(1, command);
        let becomes = ledger().take(&ingress, &Asked::of(&ingress), grounds);
        matches!(becomes, Ok(Becomes::Gathered))
    };
    let none = Grounds::default();
    assert!(gathers(&put(SHOP, b"a"), &none));
    assert!(!gathers(&put(GAME, b"a"), &none), "it may not write there");
    assert!(!gathers(&Command::Tick, &none), "it is of no namespace");
    let mut other = ledger();
    let _settled = other.apply(&Tick::at(Time::ZERO, Vec::new()), &vouchers());
    let key = SHOP.record();
    let end = End::Before(SHOP.key(b""));
    let proof = other.prove_keys(&Span::new(key, end).unwrap()).unwrap();
    let grounds = Grounds::new(vec![vouched(&other, 2, proof)]).unwrap();
    assert!(
        !gathers(&put(SHOP, b"a"), &grounds),
        "proofs ask for errands"
    );
}

#[test]
fn they_come_to_what_one_after_another_does() {
    let commands = [
        put(SHOP, b"a"),
        Command::Script(Script::new().add(SHOP.key(b"n"), 1)),
        put(GAME, b"a"),
        Command::Script(Script::new().add(SHOP.key(b"n"), 1)),
        Command::Tick,
        put(SHOP, b"b"),
    ];
    let orders = (1..).zip(&commands);
    let orders = orders.map(|(nonce, command)| order(&ingress(nonce, command)));
    let block = Tick::at(Time::ZERO, orders.collect());
    // One that watches for a moment applies each command as it comes.
    let [mut together, mut each] = [ledger(), ledger().watching(Time::new(u64::MAX))];
    let settled = together.apply(&block, &vouchers());
    assert_eq!(settled, each.apply(&block, &vouchers()));
    let applied = settled.iter().map(|one| matches!(one, Settled::Applied(_)));
    let applied: Vec<bool> = applied.collect();
    assert_eq!(applied, [true, true, false, true, false, true]);
    assert_eq!(together.attested(), each.attested());
    let counted = together.kv().get(&SHOP.key(b"n")).unwrap();
    assert_eq!(counted.as_deref(), Some(b"2".as_slice()));
}

/// Rules that do not say otherwise are taken to read all the shard holds.
#[test]
fn commands_gather_only_under_rules_that_read_them_apart() {
    #[derive(Debug)]
    struct Any;
    impl Rules for Any {
        fn read(
            &self,
            _kv: &oleaph_storage::FieldedState,
            _signed: (Principal, oleaph_storage::Deadline),
            _command: &[u8],
        ) -> Result<Command, crate::Undone<crate::replica::Disallowed>> {
            Ok(put(SHOP, b"a"))
        }
    }
    assert_eq!(Any.sight(b""), Sight::Whole);
    let mut ledger = Ledger::new(ShardState::default()).ruled(Arc::new(Any));
    let tick = ingress(1, &Command::Tick);
    let becomes = ledger.take(&tick, &Asked::of(&tick), &Grounds::default());
    assert!(matches!(becomes, Ok(Becomes::Known(Settled::Applied(_)))));
}
