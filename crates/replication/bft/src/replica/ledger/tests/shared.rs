//! A ledger of a shard that spaces share, which applies their commands
//! together, beside one that applies each as it comes.

use oleaph_levels::Level;
use std::sync::Arc;

use oleaph_crypto::Principal;
use oleaph_shard::{ShardId, ShardState};
use oleaph_storage::{Command, Deadline, End, Lifetime, Script, Span, Version, WriteBatch};

use super::super::{Becomes, Grounds};
use crate::fixture::{Tick, caller, order, vouchers};
use crate::order::{Asked, Ingress, Nonce};
use crate::replica::fixture::vouched;
use crate::replica::{Ledger, Reaps, Residence, Rules, Settled, Shared, Sight, Tenancy, Tenant};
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
    holding(WriteBatch::new())
}

/// The same, which holds what `batch` put there before.
fn holding(batch: WriteBatch) -> Ledger {
    let other = Principal::from_bytes(b"bob").unwrap();
    let owners = [(SHOP, sender()), (GAME, other)];
    let records = owners.into_iter().fold(batch, |batch, (tenant, writer)| {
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
fn a_spaces_commands_of_its_keys_gather() {
    let gathers = |command: &Command, grounds: &Grounds| {
        let ingress = ingress(1, command);
        let becomes = ledger().take(&ingress, &Asked::of(&ingress, Level::FIRST), grounds);
        matches!(becomes, Ok(Becomes::Gathered))
    };
    let none = Grounds::default();
    assert!(gathers(&put(SHOP, b"a"), &none));
    assert!(!gathers(&put(GAME, b"a"), &none), "it may not write there");
    assert!(!gathers(&Command::Tick, &none), "it is of no space");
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

/// What the shard holds for `tenant`, as its record counts it, and the units
/// that one used.
fn used(ledger: &Ledger, tenant: Tenant) -> (u64, u64) {
    let tenancy = Residence::tenancy(ledger.kv(), tenant).unwrap().unwrap();
    let usage = tenancy.usage();
    (usage.stored().bytes(), usage.total())
}

#[test]
fn what_expired_goes_for_nothing_whosever_it_is() {
    let ends = Lifetime::Until(Deadline::from_nanos(3));
    // Another's, which this sender may not write to.
    let other = WriteBatch::new().put_for(GAME.key(b"a"), "v", ends);
    let mut ledger = holding(other);
    let mut nonce = 0;
    let mut apply = |to: &mut Ledger, at: u64, commands: &[Command]| {
        let orders = commands.iter().map(|command| {
            nonce += 1;
            order(&ingress(nonce, command))
        });
        let block = Tick::at(Time::new(at), orders.collect());
        to.apply(&block, &vouchers())
    };
    let _kept = apply(&mut ledger, 0, &[put(SHOP, b"lasts")]);
    let lasting = used(&ledger, SHOP);
    let batch = [b"a", b"b"].iter().fold(WriteBatch::new(), |batch, key| {
        batch.put_for(SHOP.key(*key), "v", ends)
    });
    let _put = apply(&mut ledger, 1, &[Command::Kv(batch)]);
    let before = used(&ledger, SHOP);
    assert!(before.0 > lasting.0, "{before:?}");
    let keys = [
        SHOP.key(b"a"),
        SHOP.key(b"b"),
        GAME.key(b"a"),
        SHOP.key(b"lasts"),
    ];
    let reap = Reaps::of(keys.to_vec());
    let early = apply(&mut ledger, 2, &reap);
    assert!(matches!(&*early, [Settled::Applied(_)]), "{early:?}");
    assert_eq!(used(&ledger, SHOP), before, "in time, and for nothing");
    let _late = apply(&mut ledger, 3, &reap);
    assert_eq!(used(&ledger, SHOP), (lasting.0, before.1), "gone");
    assert_eq!(ledger.kv().get(&GAME.key(b"a")).unwrap(), None);
    let left = ledger.kv().expired(&[], 99, Deadline::MAX).unwrap();
    assert_eq!(left.keys, [[0_u8; 0]; 0], "all of them");
    // Nothing of one that is not there, nor what is no space's own.
    for key in [Tenant::new(9).key(b"a"), SHOP.record()] {
        let settled = apply(&mut ledger, 4, &Reaps::of(vec![key]));
        assert!(matches!(&*settled, [Settled::Disallowed(_)]), "{settled:?}");
    }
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
            _signed: (Principal, Deadline),
            _command: crate::Payload<'_>,
        ) -> Result<Command, crate::Undone<crate::replica::Disallowed>> {
            Ok(put(SHOP, b"a"))
        }
    }
    assert_eq!(Any.sight(b""), Sight::Whole);
    let mut ledger = Ledger::new(ShardState::default()).ruled(Arc::new(Any));
    let tick = ingress(1, &Command::Tick);
    let becomes = ledger.take(&tick, &Asked::of(&tick, Level::FIRST), &Grounds::default());
    assert!(matches!(becomes, Ok(Becomes::Known(Settled::Applied(_)))));
}
