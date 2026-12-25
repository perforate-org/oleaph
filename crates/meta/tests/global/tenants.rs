//! A namespace of a shared shard, from its opening to the end of its name:
//! the directory and the shard each act on proofs of what the other holds.

use std::sync::Arc;

use oleaph_bft::dag::Applied as Said;
use oleaph_bft::{
    Certified, Errand, Grounds, Ingress, Ledger, Nonce, Order, Rules, Setting, Settled, Shared,
    SignedIngress, Tenancy, Tenant, Terms, Time, Vouchers,
};
use oleaph_crypto::{Principal, SigningKey};
use oleaph_meta::tenants::{Ask, Tenants};
use oleaph_shard::{Applied, NamespaceId, Shard, ShardId, ShardState};
use oleaph_storage::{End, KvState, Outcome, Span};

use super::domain_of;
use super::fixture::{attested, committee, key, voting};

const DIRECTORY: ShardId = ShardId::new(2);
const EAST: ShardId = ShardId::new(3);
const WEST: ShardId = ShardId::new(4);
const MEMBERS: [u64; 4] = [11, 12, 13, 14];
const SHOP: Tenant = Tenant::new(1);

fn vouchers(shard: ShardId) -> Vouchers {
    Vouchers::new(committee(&MEMBERS), domain_of(shard.get(), &MEMBERS))
}

/// A steward of the directory.
fn steward() -> SigningKey {
    key(98)
}

/// An owner of namespaces.
fn owner() -> SigningKey {
    key(99)
}

/// A shard under rules of its own, which believes one other.
struct Side {
    ledger: Ledger,
    nonce: u8,
}

impl Side {
    fn new(here: ShardId, peer: ShardId, rules: Arc<dyn Rules>) -> Self {
        let terms = Terms::first()
            .with(Setting::Prove)
            .with(Setting::Peer(peer, vouchers(peer)));
        let state = ShardState::new(Shard::whole(NamespaceId::DEFAULT, here), KvState::default());
        Self {
            ledger: Ledger::new(state).on(terms).ruled(rules),
            nonce: 0,
        }
    }

    /// What becomes of `command`, which `client` signs, on `proof`.
    fn settle(
        &mut self,
        client: &SigningKey,
        command: Vec<u8>,
        proof: Option<Certified>,
    ) -> Settled {
        self.nonce = self.nonce.checked_add(1).unwrap();
        let sender = Principal::of(&client.verifying_key());
        let ingress = Ingress::new(Time::new(5), Nonce::new([self.nonce; 16]), sender, command);
        let signed = SignedIngress::sign(client, self.ledger.shard(), ingress);
        let order = match proof {
            None => Order::Command(signed),
            Some(proof) => Grounds::new(vec![proof]).unwrap().order(signed).unwrap(),
        };
        let here = vouchers(self.ledger.shard().id());
        let mut settled = self
            .ledger
            .advance(Time::ZERO, [order.encode().as_slice()], &here)
            .unwrap();
        settled.remove(0)
    }

    /// The proof of what it holds under `key`.
    fn proof(&self, key: &[u8]) -> Certified {
        let alone = Span::new(key, End::Before([key, &[0]].concat())).unwrap();
        let applied = Said::new(self.ledger.height(), self.ledger.attested());
        let domain = domain_of(self.ledger.shard().id().get(), &MEMBERS);
        Certified::new(
            self.ledger.prove_keys(&alone).unwrap(),
            attested(applied, voting(&committee(&MEMBERS), &[11, 12, 13]), domain),
        )
    }
}

fn done(settled: &Settled) {
    let committed = matches!(
        settled,
        Settled::Applied(Applied::Data(Outcome::Committed(_)))
    );
    assert!(committed, "{settled:?}");
}

/// The directory, which places namespaces on `EAST` alone, and `EAST`.
fn sides() -> (Side, Side) {
    let steward = steward();
    let rules = Tenants::new([Principal::of(&steward.verifying_key())]);
    let mut directory = Side::new(DIRECTORY, EAST, Arc::new(rules));
    let share = Ask::Share(EAST).to_bytes().unwrap();
    done(&directory.settle(&steward, share, None));
    let shared = Side::new(EAST, DIRECTORY, Arc::new(Shared::new(DIRECTORY)));
    (directory, shared)
}

/// Has the directory do what the owner asks.
fn ask(directory: &mut Side, ask: &Ask, proof: Option<Certified>) -> Settled {
    directory.settle(&owner(), ask.to_bytes().unwrap(), proof)
}

/// Has `shard` run its errand at `place`.
fn run(directory: &Side, shard: &mut Side, place: u64) {
    let proof = directory.proof(&Errand::key(EAST, place));
    done(&shard.settle(&owner(), Vec::new(), Some(proof)));
}

#[test]
fn a_name_is_free_again_once_its_shard_is_proved_to_have_erased_it() {
    let (mut directory, mut east) = sides();
    let open = Ask::Open("shop".parse().unwrap());
    let bury = Ask::Bury(SHOP);
    let refused = |settled: &Settled| {
        let Settled::Disallowed(why) = settled else {
            panic!("{settled:?}");
        };
        let why = why.to_string();
        assert!(why.contains("no proof shows t1 erased"), "{why}");
    };

    done(&ask(&mut directory, &open, None));
    run(&directory, &mut east, 0);
    assert!(Tenancy::of(east.ledger.kv(), SHOP).unwrap().is_some());
    let opened = east.proof(Errand::COUNT);
    refused(&ask(&mut directory, &bury, Some(opened.clone())));

    done(&ask(&mut directory, &Ask::Erase(SHOP), None));
    refused(&ask(&mut directory, &bury, Some(opened)));
    run(&directory, &mut east, 1);
    assert_eq!(Tenancy::of(east.ledger.kv(), SHOP).unwrap(), None);

    let erased = east.proof(Errand::COUNT);
    done(&ask(&mut directory, &bury, Some(erased)));
    let kv = directory.ledger.kv();
    assert_eq!(Tenants::listed(kv, SHOP).unwrap(), None);
    for place in [0, 1] {
        assert_eq!(Tenants::errand(kv, EAST, place).unwrap(), None, "{place}");
    }

    // As empty as a shard that never had any, and the first of the two.
    let share = Ask::Share(WEST).to_bytes().unwrap();
    done(&directory.settle(&steward(), share, None));
    done(&ask(&mut directory, &open, None));
    let reopened = directory.ledger.kv();
    let again = Tenants::named(reopened, &"shop".parse().unwrap()).unwrap();
    assert_eq!(again, Some(Tenant::new(2)), "a number of its own");
    let errand = Tenants::errand(reopened, EAST, 2).unwrap();
    assert!(matches!(errand, Some(Errand::Open(..))), "{errand:?}");
}

#[test]
fn only_a_burial_is_asked_on_proofs() {
    let (mut directory, east) = sides();
    let open = Ask::Open("shop".parse().unwrap());
    let settled = ask(&mut directory, &open, Some(east.proof(Errand::COUNT)));
    let Settled::Disallowed(why) = &settled else {
        panic!("{settled:?}");
    };
    assert!(
        why.to_string().contains("only a burial takes proofs"),
        "{why}"
    );
}
