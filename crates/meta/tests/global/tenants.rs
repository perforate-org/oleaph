//! A namespace of a shared shard, from its opening to the end of its name:
//! the directory and the shard each act on proofs of what the other holds.

use std::sync::Arc;

use oleaph_bft::dag::Applied as Said;
use oleaph_bft::{
    Awaited, Certified, Errand, Grounds, Ingress, Ledger, Nonce, Order, Quota, Residence, Rules,
    Setting, Settled, Shared, SignedIngress, Tenant, Terms, Time, Vouchers,
};
use oleaph_crypto::{Principal, SigningKey};
use oleaph_meta::tenants::{Ask, Listed, Phase, Tenants};
use oleaph_shard::{Applied, NamespaceId, Shard, ShardId, ShardState};
use oleaph_storage::{
    Command, Deadline, End, KvState, Lifetime, Outcome, Span, Window, WriteBatch,
};

use super::domain_of;
use super::fixture::{attested, committee, key, voting};

const DIRECTORY: ShardId = ShardId::new(2);
const EAST: ShardId = ShardId::new(3);
const WEST: ShardId = ShardId::new(4);
const MEMBERS: [u64; 4] = [11, 12, 13, 14];
const SHOP: Tenant = Tenant::new(1);
/// One second of a shard's clock.
const SECOND: Time = Time::new(1_000_000_000);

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

/// A shard under rules of its own, which believes others.
struct Side {
    ledger: Ledger,
    nonce: u8,
}

impl Side {
    fn new(here: ShardId, peers: &[ShardId], rules: Arc<dyn Rules>) -> Self {
        let proving = Terms::first().with(Setting::Prove);
        let terms = peers.iter().fold(proving, |terms, peer| {
            terms.with(Setting::Peer(*peer, NamespaceId::DEFAULT, vouchers(*peer)))
        });
        let state = ShardState::new(Shard::whole(NamespaceId::DEFAULT, here), KvState::default());
        Self {
            ledger: Ledger::new(state).on(terms).ruled(rules),
            nonce: 0,
        }
    }

    /// `command`, which `client` signs, on `proof`, as a block holds it.
    fn order(
        &mut self,
        client: &SigningKey,
        command: Vec<u8>,
        proof: Option<Certified>,
    ) -> Vec<u8> {
        self.nonce = self.nonce.checked_add(1).unwrap();
        let sender = Principal::of(&client.verifying_key());
        let ingress = Ingress::new(SECOND, Nonce::new([self.nonce; 16]), sender, command);
        let signed = SignedIngress::sign(client, self.ledger.shard(), ingress);
        let order = match proof {
            None => Order::Command(signed),
            Some(proof) => Grounds::new(vec![proof]).unwrap().order(signed).unwrap(),
        };
        order.encode()
    }

    /// What becomes of `orders` in a height at `time`.
    fn height(&mut self, time: Time, orders: &[Vec<u8>]) -> Vec<Settled> {
        let here = vouchers(self.ledger.shard().id());
        let orders = orders.iter().map(Vec::as_slice);
        self.ledger.advance(time, orders, &here).unwrap()
    }

    /// What becomes of `command`, which `client` signs, on `proof`.
    fn settle(
        &mut self,
        client: &SigningKey,
        command: Vec<u8>,
        proof: Option<Certified>,
    ) -> Settled {
        let order = self.order(client, command, proof);
        self.height(Time::ZERO, &[order]).remove(0)
    }

    /// The proof of what it holds under `key`.
    fn proof(&self, key: &[u8]) -> Certified {
        let alone = Span::new(key, End::Before([key, &[0]].concat())).unwrap();
        self.proof_of(&Window::from(alone))
    }

    /// The proof of what it holds of `window`.
    fn proof_of(&self, window: &Window) -> Certified {
        let version = self.ledger.kv().version();
        let applied = Said::new(self.ledger.height(), self.ledger.attested());
        let domain = domain_of(self.ledger.shard().id().get(), &MEMBERS);
        Certified::new(
            self.ledger.prove_keys_at(window, version).unwrap(),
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

/// Shard `here`, which namespaces share, and which believes `other`, another.
fn sharing(here: ShardId, other: ShardId) -> Side {
    let shared = Shared::new(DIRECTORY);
    Side::new(here, &[DIRECTORY, other], Arc::new(shared))
}

/// The directory, which places namespaces on `EAST` alone, and `EAST`.
fn sides() -> (Side, Side) {
    let steward = steward();
    let rules = Tenants::new([Principal::of(&steward.verifying_key())]);
    let mut directory = Side::new(DIRECTORY, &[EAST, WEST], Arc::new(rules));
    let share = Ask::Share(EAST).to_bytes().unwrap();
    done(&directory.settle(&steward, share, None));
    (directory, sharing(EAST, WEST))
}

/// Has the directory do what the owner asks.
fn ask(directory: &mut Side, ask: &Ask, proof: Option<Certified>) -> Settled {
    directory.settle(&owner(), ask.to_bytes().unwrap(), proof)
}

/// Has `shard` run its errand at `place`.
fn run(directory: &Side, shard: &mut Side, place: u64) {
    let here = shard.ledger.shard().id();
    let proof = directory.proof(&Errand::key(here, place));
    done(&shard.settle(&owner(), Vec::new(), Some(proof)));
}

#[test]
fn a_name_is_free_again_once_its_shard_is_proved_to_have_erased_it() {
    let (mut directory, mut east) = sides();
    let open = Ask::Open("shop".parse().unwrap());
    let bury = Ask::Learn(SHOP);
    let refused = |settled: &Settled| {
        let Settled::Disallowed(why) = settled else {
            panic!("{settled:?}");
        };
        let why = why.to_string();
        assert!(why.contains("no proof shows t1 moved or erased"), "{why}");
    };

    done(&ask(&mut directory, &open, None));
    run(&directory, &mut east, 0);
    assert!(
        Residence::tenancy(east.ledger.kv(), SHOP)
            .unwrap()
            .is_some()
    );
    let opened = east.proof(Errand::COUNT);
    refused(&ask(&mut directory, &bury, Some(opened.clone())));

    done(&ask(&mut directory, &Ask::Erase(SHOP), None));
    refused(&ask(&mut directory, &bury, Some(opened)));
    run(&directory, &mut east, 1);
    assert_eq!(Residence::tenancy(east.ledger.kv(), SHOP).unwrap(), None);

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
fn a_namespace_past_its_share_writes_again_the_next_second() {
    let (mut directory, mut east) = sides();
    let shared = Shared::new(DIRECTORY).on(Quota::new(1, 1));
    east.ledger = east.ledger.ruled(Arc::new(shared));
    done(&ask(
        &mut directory,
        &Ask::Open("shop".parse().unwrap()),
        None,
    ));
    run(&directory, &mut east, 0);

    let put = |side: &mut Side, client: &SigningKey, key: &str| {
        let batch = WriteBatch::new().put(SHOP.key(key.as_bytes()), "v");
        let command = Command::Kv(batch).encode().unwrap().payload().to_vec();
        side.order(client, command, None)
    };
    let past = |settled: &Settled| {
        let Settled::Disallowed(why) = settled else {
            panic!("{settled:?}");
        };
        assert!(why.to_string().contains("used its share"), "{why}");
    };
    let used = |side: &Side| {
        let tenancy = Residence::tenancy(side.ledger.kv(), SHOP).unwrap().unwrap();
        tenancy.usage().total()
    };

    // Whoever may not write to it uses nothing of its share.
    let orders = [
        put(&mut east, &steward(), "other"),
        put(&mut east, &owner(), "a"),
        put(&mut east, &owner(), "b"),
        put(&mut east, &owner(), "c"),
    ];
    let settled = east.height(Time::ZERO, &orders);
    let [Settled::Disallowed(_), one, two, three] = settled.as_slice() else {
        panic!("{settled:?}");
    };
    done(one);
    done(two);
    past(three);
    assert_eq!(east.ledger.kv().get(&SHOP.key(b"c")).unwrap(), None);
    assert_eq!(used(&east), 2);

    let again = put(&mut east, &owner(), "c");
    past(&east.height(Time::ZERO, &[again])[0]);
    let later = put(&mut east, &owner(), "c");
    done(&east.height(SECOND, &[later])[0]);
    assert_eq!(used(&east), 3, "in all");
}

#[test]
fn a_full_namespace_writes_again_once_it_made_room() {
    let (mut directory, mut east) = sides();
    let shared = Shared::new(DIRECTORY).on(Quota::DEFAULT.holding(20));
    east.ledger = east.ledger.ruled(Arc::new(shared));
    done(&ask(
        &mut directory,
        &Ask::Open("shop".parse().unwrap()),
        None,
    ));
    run(&directory, &mut east, 0);

    let mut height = |batches: Vec<WriteBatch>| {
        let orders = batches.into_iter().map(|batch| {
            let command = Command::Kv(batch).encode().unwrap().payload().to_vec();
            east.order(&owner(), command, None)
        });
        let orders: Vec<_> = orders.collect();
        let settled = east.height(Time::ZERO, &orders);
        settled
            .iter()
            .map(|one| match one {
                Settled::Disallowed(why) => why.to_string(),
                other @ (Settled::Applied(_) | _) => {
                    done(other);
                    String::new()
                }
            })
            .collect::<Vec<_>>()
    };
    let put = |key: &str| WriteBatch::new().put(SHOP.key(key.as_bytes()), "0123456789");
    let remove = |key: &str| WriteBatch::new().delete(SHOP.key(key.as_bytes()));
    let (taken, full) = ("", "t1 holds as much as the shard lets it");
    // What a height writes counts at its end.
    assert_eq!(height(vec![put("a"), put("b")]), [taken, taken]);
    let both = height(vec![put("c"), remove("a"), put("c")]);
    assert_eq!(both, [full, taken, full]);
    assert_eq!(height(vec![remove("b")]), [taken]);
    assert_eq!(height(vec![put("c")]), [taken]);
}

#[test]
fn only_what_a_shard_did_is_asked_on_proofs() {
    let (mut directory, east) = sides();
    let open = Ask::Open("shop".parse().unwrap());
    let settled = ask(&mut directory, &open, Some(east.proof(Errand::COUNT)));
    let Settled::Disallowed(why) = &settled else {
        panic!("{settled:?}");
    };
    assert!(
        why.to_string().contains("what is asked takes no proofs"),
        "{why}"
    );
}

/// The directory, `EAST`, where the owner opened `SHOP`, and `WEST`, which
/// takes namespaces too.
fn three() -> (Side, Side, Side) {
    let (mut directory, mut east) = sides();
    let open = Ask::Open("shop".parse().unwrap());
    done(&ask(&mut directory, &open, None));
    run(&directory, &mut east, 0);
    let share = Ask::Share(WEST).to_bytes().unwrap();
    done(&directory.settle(&steward(), share, None));
    (directory, east, sharing(WEST, EAST))
}

/// Has the directory ask for `SHOP` to move to `to`.
fn shift(directory: &mut Side, to: ShardId) -> Settled {
    let ask = Ask::Move(SHOP, to).to_bytes().unwrap();
    directory.settle(&steward(), ask, None)
}

/// Why `settled` was not allowed.
fn refusal(settled: &Settled) -> String {
    let why = if let Settled::Disallowed(why) = settled {
        Some(why.to_string())
    } else {
        None
    };
    why.unwrap()
}

fn write(side: &mut Side, batch: WriteBatch) -> Settled {
    let command = Command::Kv(batch).encode().unwrap().payload().to_vec();
    side.settle(&owner(), command, None)
}

/// What `side` waits for of `SHOP`.
fn awaited(side: &Side) -> Option<Awaited> {
    match Residence::of(side.ledger.kv(), SHOP).unwrap() {
        Some(Residence::Awaited(awaited)) => Some(awaited),
        _ => None,
    }
}

/// Has `taker` take the next chunk of `SHOP` as `giver` holds it.
fn land(giver: &Side, taker: &mut Side) -> Settled {
    let chunk = awaited(taker).unwrap().chunk(SHOP).unwrap();
    taker.settle(&owner(), SHOP.landing(), Some(giver.proof_of(&chunk)))
}

/// Has the directory learn what it waits for of `SHOP`, as `side` proves it.
fn learn(directory: &mut Side, side: &Side) -> Settled {
    let (shard, key) = listed(directory).awaits(SHOP).unwrap();
    assert_eq!(shard, side.ledger.shard().id(), "whose word it waits for");
    let proof = side.proof(&key);
    ask(directory, &Ask::Learn(SHOP), Some(proof))
}

fn listed(directory: &Side) -> Listed {
    let kv = directory.ledger.kv();
    Tenants::listed(kv, SHOP).unwrap().unwrap()
}

/// All `side` holds of `SHOP` but its record: its keys and their values.
fn held(side: &Side) -> Vec<(Vec<u8>, Vec<u8>)> {
    let kv = side.ledger.kv();
    let all = kv.iter().map(Result::unwrap);
    let own = all.filter(|(key, _)| key.starts_with(&SHOP.get().to_be_bytes()));
    own.filter(|(key, _)| **key != SHOP.record())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

#[test]
fn a_namespace_moves_with_all_it_holds_and_back() {
    let (mut directory, mut east, mut west) = three();
    // More than one chunk brings.
    let many = (0..1500_u16).fold(WriteBatch::new(), |batch, number| {
        batch.put(SHOP.key(&number.to_be_bytes()), "v")
    });
    let later = Lifetime::Until(Deadline::from_millis(1 << 50));
    done(&write(&mut east, many.put_for(SHOP.key(b"z"), "w", later)));
    let before = held(&east);
    let used = |side: &Side| {
        let tenancy = Residence::tenancy(side.ledger.kv(), SHOP).unwrap();
        tenancy.unwrap().usage()
    };
    let usage = used(&east);

    done(&shift(&mut directory, WEST));
    assert!(matches!(listed(&directory).phase(), Phase::Moving(to) if to.to() == WEST));
    run(&directory, &mut west, 0);
    assert_eq!(Awaited::all(west.ledger.kv()).unwrap(), [SHOP].into());
    let unshown = "no proof shows what";
    assert!(
        refusal(&land(&east, &mut west)).contains(unshown),
        "not yet"
    );

    run(&directory, &mut east, 1);
    for side in [&mut east, &mut west] {
        let one = WriteBatch::new().put(SHOP.key(b"a"), "1");
        assert!(refusal(&write(side, one)).contains("is not on the shard"));
    }
    let once = Side {
        ledger: east.ledger.clone(),
        nonce: 0,
    };
    done(&land(&east, &mut west));
    let unproved = refusal(&learn(&mut directory, &west));
    assert!(unproved.contains("no proof shows t1 moved"), "{unproved}");
    done(&land(&east, &mut west));
    assert_eq!(awaited(&west), None);
    assert_eq!(Awaited::all(west.ledger.kv()).unwrap(), [].into());
    assert_eq!((held(&west), used(&west)), (before, usage));
    done(&write(&mut west, WriteBatch::new().delete(SHOP.key(b"z"))));
    assert_eq!(used(&west).stored().bytes(), usage.stored().bytes() - 20);

    // It came, so the first forgets it.
    done(&learn(&mut directory, &west));
    assert_eq!(
        (listed(&directory).shard(), listed(&directory).phase()),
        (WEST, Phase::Open)
    );
    assert!(refusal(&shift(&mut directory, EAST)).contains("t1 is still moving"));
    let kept = refusal(&learn(&mut directory, &east));
    assert!(kept.contains("no proof shows t1 moved"), "{kept}");
    run(&directory, &mut east, 2);
    run(&directory, &mut east, 2);
    assert_eq!(held(&east), []);
    done(&learn(&mut directory, &east));
    assert_eq!(listed(&directory).awaits(SHOP), None);
    assert!(
        Tenants::pending(directory.ledger.kv(), 9)
            .unwrap()
            .is_empty()
    );

    // And back, where an old proof of what it once was brings nothing.
    let holding = held(&west);
    done(&shift(&mut directory, EAST));
    run(&directory, &mut west, 1);
    run(&directory, &mut east, 3);
    done(&land(&west, &mut east));
    done(&land(&west, &mut east));
    assert_eq!(held(&east), holding);
    done(&learn(&mut directory, &east));
    assert_eq!(listed(&directory).opened(), 3, "where it was expected");
    run(&directory, &mut west, 2);
    run(&directory, &mut west, 2);
    done(&learn(&mut directory, &west));
    let kv = directory.ledger.kv();
    let left = [EAST, WEST].into_iter().flat_map(|shard| {
        (0..9).filter_map(move |place| Tenants::errand(kv, shard, place).unwrap())
    });
    assert_eq!(left.count(), 1, "the one that brought it");

    // What it gave the first time is not what it gives the next.
    done(&shift(&mut directory, WEST));
    let phase = listed(&directory).phase();
    assert!(
        matches!(phase, Phase::Moving(to) if (to.given(), to.expected()) == (4, 3)),
        "{phase:?}"
    );
    run(&directory, &mut west, 3);
    assert!(refusal(&land(&once, &mut west)).contains(unshown));
    run(&directory, &mut east, 4);
    done(&land(&east, &mut west));
}

#[test]
fn a_chunk_from_before_the_namespace_was_given_brings_nothing() {
    let (mut directory, mut east, mut west) = three();
    let many = (0..1500_u16).fold(WriteBatch::new(), |batch, number| {
        batch.put(SHOP.key(&number.to_be_bytes()), "v")
    });
    done(&write(&mut east, many));
    done(&shift(&mut directory, WEST));
    run(&directory, &mut west, 0);
    let early = east.ledger.clone();
    let write_late = WriteBatch::new().put(SHOP.key(&1400_u16.to_be_bytes()), "late");
    done(&write(&mut east, write_late));
    run(&directory, &mut east, 1);
    done(&land(&east, &mut west));

    let early = Side {
        ledger: early,
        nonce: 0,
    };
    assert!(refusal(&land(&early, &mut west)).contains("no proof shows what"));
    done(&land(&east, &mut west));
    assert_eq!(held(&west), held(&east));
}

#[test]
fn only_a_steward_moves_a_namespace_and_only_to_a_shared_shard() {
    let (mut directory, mut east, mut west) = three();
    let mine = Ask::Move(SHOP, WEST);
    assert!(refusal(&ask(&mut directory, &mine, None)).contains("no steward"));
    let nowhere = shift(&mut directory, ShardId::new(9));
    assert!(
        refusal(&nowhere).contains("s9 is not shared"),
        "{nowhere:?}"
    );
    assert!(refusal(&shift(&mut directory, EAST)).contains("is on s3 already"));

    done(&shift(&mut directory, WEST));
    let erase = Ask::Erase(SHOP);
    for settled in [
        ask(&mut directory, &erase, None),
        shift(&mut directory, WEST),
    ] {
        assert!(refusal(&settled).contains("t1 is still moving"));
    }
    run(&directory, &mut east, 1);
    run(&directory, &mut west, 0);
    done(&land(&east, &mut west));
    done(&learn(&mut directory, &west));

    // Erased while its copy is left: gone once both are.
    done(&ask(&mut directory, &erase, None));
    run(&directory, &mut west, 1);
    run(&directory, &mut east, 2);
    done(&learn(&mut directory, &east));
    done(&learn(&mut directory, &west));
    assert_eq!(Tenants::listed(directory.ledger.kv(), SHOP).unwrap(), None);
    assert!(
        Tenants::pending(directory.ledger.kv(), 9)
            .unwrap()
            .is_empty()
    );
}
