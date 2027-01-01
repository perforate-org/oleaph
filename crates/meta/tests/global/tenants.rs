//! A space of a shared shard, from its opening to the end of its name:
//! the directory and the shard each act on proofs of what the other holds.

use std::iter;
use std::sync::Arc;
use std::time::Duration;

use oleaph_bft::dag::{Applied as Said, Recollection};
use oleaph_bft::{
    Addressee, Awaited, Burden, Bygone, Certified, Credits, Deposit, Epoch, Errand, Grounds,
    Ingress, Ledger, Move, Nonce, Order, Overdue, Prices, Quota, Residence, Roll, Rules, Setting,
    Settled, Shared, SignedIngress, Tenant, Terms, Till, Time, Vouchers,
};
use oleaph_crypto::{Principal, SigningKey};
use oleaph_meta::global::{Listings, Standing};
use oleaph_meta::tenants::{Ask, Listed, Naming, Phase, Taking, Tenants, standings};
use oleaph_shard::{Applied, Shard, ShardId, ShardState, SpaceId};
use oleaph_storage::{
    Command, Deadline, End, KvState, Lifetime, Outcome, Span, Window, WriteBatch,
};

use super::fixture::{attested_at, change, committee, key, listing, voting};
use super::{closed, domain_of};

mod emptying;
mod founding;
mod heirs;
mod leaving;
mod recalling;

const DIRECTORY: ShardId = ShardId::new(2);
const EAST: ShardId = ShardId::new(3);
const WEST: ShardId = ShardId::new(4);
/// A shard the directory is told nothing of.
const NORTH: ShardId = ShardId::new(5);
const MEMBERS: [u64; 4] = [11, 12, 13, 14];
const SHOP: Tenant = Tenant::new(1);
/// How long what a client signs may wait.
const MINUTE: Duration = Duration::from_secs(60);
/// One second of a shard's clock.
const SECOND: Time = seconds(1);

/// How many seconds `count` minutes are.
const fn minutes(count: u64) -> u64 {
    count.saturating_mul(60)
}

/// `count` seconds of a shard's clock.
const fn seconds(count: u64) -> Time {
    Time::new(count.saturating_mul(1_000_000_000))
}

fn vouchers(shard: ShardId) -> Vouchers {
    Vouchers::new(
        Epoch::FIRST,
        committee(&MEMBERS),
        domain_of(shard.get(), &MEMBERS),
    )
}

/// A steward of the directory.
fn steward() -> SigningKey {
    key(98)
}

/// An owner of spaces.
fn owner() -> SigningKey {
    key(99)
}

/// A shard under rules of its own, which believes others.
#[derive(Clone)]
struct Side {
    ledger: Ledger,
    nonce: u8,
    clock: Time,
}

impl Side {
    fn new(here: ShardId, peers: &[ShardId], rules: Arc<dyn Rules>) -> Self {
        let proving = Terms::first().with(Setting::Prove);
        let terms = peers.iter().fold(proving, |terms, peer| {
            terms.with(Setting::Peer(*peer, SpaceId::DEFAULT, vouchers(*peer)))
        });
        let state = ShardState::new(Shard::whole(SpaceId::DEFAULT, here), KvState::default());
        Self {
            ledger: Ledger::new(state).on(terms).ruled(rules),
            nonce: 0,
            clock: Time::ZERO,
        }
    }

    /// `command`, which `client` signs, on `proofs`, as a block holds it.
    fn order(
        &mut self,
        client: &SigningKey,
        command: Vec<u8>,
        proofs: impl IntoIterator<Item = Certified>,
    ) -> Vec<u8> {
        let grounds = proofs.into_iter().map(|proof| Grounds::new(vec![proof]));
        let grounds = grounds.reduce(|all, more| all?.and(more?)).flatten();
        self.grounded(client, command, grounds)
    }

    /// `command`, which `client` signs, on `grounds`, as a block holds it.
    fn grounded(
        &mut self,
        client: &SigningKey,
        command: Vec<u8>,
        grounds: Option<Grounds>,
    ) -> Vec<u8> {
        self.nonce = self.nonce.checked_add(1).unwrap();
        let sender = Principal::of(&client.verifying_key());
        let ingress = Ingress::new(
            self.clock.after(MINUTE),
            Nonce::new([self.nonce; 16]),
            sender,
            command,
        );
        let here = self.ledger.shard();
        let whom = Addressee::new(here, &vouchers(here.id()));
        let signed = SignedIngress::sign(client, &whom, ingress);
        let order = match grounds {
            None => Order::Command(signed),
            Some(grounds) => grounds.order(signed).unwrap(),
        };
        order.encode()
    }

    /// What becomes of `orders` in a height at `time`.
    fn height(&mut self, time: Time, orders: &[Vec<u8>]) -> Vec<Settled> {
        let here = vouchers(self.ledger.shard().id());
        let orders = orders.iter().map(Vec::as_slice);
        self.ledger.advance(time, orders, &here).unwrap()
    }

    /// What becomes of `command`, which `client` signs, on `proofs`.
    fn settle(
        &mut self,
        client: &SigningKey,
        command: Vec<u8>,
        proofs: impl IntoIterator<Item = Certified>,
    ) -> Settled {
        let order = self.order(client, command, proofs);
        self.height(self.clock, &[order]).remove(0)
    }

    /// What becomes of `command`, which the owner signs, on `grounds`.
    fn takes(&mut self, command: Vec<u8>, grounds: Option<Grounds>) -> Settled {
        let order = self.grounded(&owner(), command, grounds);
        self.height(self.clock, &[order]).remove(0)
    }

    /// What becomes of `order`, which a member offers.
    fn take(&mut self, order: &Order) -> Settled {
        self.height(self.clock, &[order.encode()]).remove(0)
    }

    /// What it was, as its record gives it back as the second of `at` begins, which it
    /// is to be in by then.
    fn recollected(&self, at: Deadline) -> Recollection {
        let mut later = self.clone();
        later.clock = Time::at(at);
        let _none = later.height(later.clock, &[]);
        let any = Window::from(Span::only(&[]));
        let word = (later.proof_of(&any), vouchers(self.ledger.shard().id()));
        Recollection::new(self.ledger.clone(), Vec::new(), word)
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
            attested_at(
                self.clock.max(Time::new(1)),
                applied,
                voting(&committee(&MEMBERS), &[11, 12, 13]),
                domain,
            ),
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

/// Shard `here`, which spaces share, and which believes `other`, another.
fn sharing(here: ShardId, other: ShardId) -> Side {
    let shared = Shared::new(DIRECTORY);
    Side::new(here, &[DIRECTORY, other], Arc::new(shared))
}

/// The directory, which places spaces on `EAST` alone, and `EAST`.
fn sides() -> (Side, Side) {
    calling(Naming::AsAsked)
}

/// The same, of a directory that calls the spaces by `naming`.
fn calling(naming: Naming) -> (Side, Side) {
    let steward = steward();
    let rules = Tenants::new([Principal::of(&steward.verifying_key())]).called(naming);
    let mut directory = Side::new(DIRECTORY, &[EAST, WEST], Arc::new(rules));
    done(&share(&mut directory, EAST));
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
    done(&share(&mut directory, WEST));
    done(&ask(&mut directory, &open, None));
    let reopened = directory.ledger.kv();
    let again = Tenants::listed(reopened, Tenant::new(2)).unwrap().unwrap();
    assert_eq!(again.name().as_str(), "shop", "of a number of its own");
    let errand = Tenants::errand(reopened, EAST, 2).unwrap();
    assert!(matches!(errand, Some(Errand::Open(..))), "{errand:?}");
}

//= docs/shared-shards.md#tag-the-names
//# No tag is ever given twice.
#[test]
fn a_tagged_name_does_not_come_back_and_what_it_was_asked_for_by_does() {
    let (mut directory, mut east) = calling(Naming::Tagged);
    let open = Ask::Open("shop".parse().unwrap());
    let mut names = Vec::new();
    for (number, place) in [(1, 0), (2, 2)] {
        let tenant = Tenant::new(number);
        done(&ask(&mut directory, &open, None));
        run(&directory, &mut east, place);
        let listed = Tenants::listed(directory.ledger.kv(), tenant).unwrap();
        names.push(listed.unwrap().name().to_string());
        done(&ask(&mut directory, &Ask::Erase(tenant), None));
        run(&directory, &mut east, place + 1);
        let erased = east.proof(Errand::COUNT);
        done(&ask(&mut directory, &Ask::Learn(tenant), Some(erased)));
    }
    assert_eq!(names, ["shop-r6f6zyk", "shop-gbtczx4"]);
}

//= docs/shared-shards.md#limits
//# the write is refused, and works again the next second
#[test]
fn a_space_past_its_share_writes_again_the_next_second() {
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

//= docs/shared-shards.md#limits
//# A full space can still read and delete.
#[test]
fn a_full_space_writes_again_once_it_made_room() {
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
/// takes spaces too.
fn three() -> (Side, Side, Side) {
    let (mut directory, mut east) = sides();
    let open = Ask::Open("shop".parse().unwrap());
    done(&ask(&mut directory, &open, None));
    run(&directory, &mut east, 0);
    done(&share(&mut directory, WEST));
    (directory, east, sharing(WEST, EAST))
}

/// Has the directory ask for `SHOP` to move to `to`.
fn shift(directory: &mut Side, to: ShardId) -> Settled {
    let ask = Ask::Move(SHOP, to).to_bytes().unwrap();
    directory.settle(&steward(), ask, None)
}

/// More than one chunk of a move brings, and less than two.
fn two_chunks() -> WriteBatch {
    (0..4100_u16).fold(WriteBatch::new(), |batch, number| {
        batch.put(SHOP.key(&number.to_be_bytes()), "v")
    })
}

/// Has `side` erase [`two_chunks`], as the directory's errand at `place` says:
/// steps between the first and the last touch nothing but keys of the space.
fn erase(directory: &Side, side: &mut Side, place: u64) {
    for _step in 0..5 {
        run(directory, side, place);
    }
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

/// Has `giver` let `SHOP` go, as `taker` proves how much of it it has.
fn let_go(giver: &mut Side, taker: &Side) -> Settled {
    giver.settle(&owner(), SHOP.landing(), Some(taker.proof(&SHOP.record())))
}

/// What begins to bring `tenant` back from `then`, or brings of it what `window`
/// holds, and what proves that.
fn brings(
    then: &Recollection,
    tenant: Tenant,
    window: Option<Window>,
) -> (Vec<u8>, Option<Grounds>) {
    let Some(window) = window else {
        let (testimony, proofs) = then.begin(tenant).unwrap();
        return (testimony.to_bytes().unwrap(), proofs);
    };
    (tenant.landing(), then.show(&window).unwrap())
}

/// The shard that is asked to bring `tenant` back, and what it is: that space, by
/// which move, and from where; `None` when none is.
fn recalled(directory: &Side, tenant: Tenant) -> Option<(ShardId, (Tenant, Move, Bygone))> {
    let kv = directory.ledger.kv();
    let entry = Tenants::listed(kv, tenant).unwrap()?;
    let Phase::Recalling(recalling) = entry.phase() else {
        return None;
    };
    let (to, place) = recalling.asked();
    let Errand::Recall(of, by, from) = Tenants::errand(kv, to, place).unwrap()? else {
        return None;
    };
    Some((to, (of, by, from)))
}

/// Brings `taker` all of `SHOP`, which `giver` lets go once it nearly did.
fn bring(giver: &mut Side, taker: &mut Side) {
    while !awaited(taker).unwrap().is_copied(SHOP) {
        done(&land(giver, taker));
    }
    done(&let_go(giver, taker));
    done(&land(giver, taker));
    assert_eq!(awaited(taker), None, "it is there");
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

/// All `side` holds of `SHOP` but its record and its trail: its keys and
/// their values.
fn held(side: &Side) -> Vec<(Vec<u8>, Vec<u8>)> {
    let kv = side.ledger.kv();
    let all = kv.iter().map(Result::unwrap);
    let own = all.filter(|(key, _)| key.starts_with(&SHOP.get().to_be_bytes()));
    own.filter(|(key, _)| **key != SHOP.record() && **key <= *SHOP.fence())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

//= docs/shared-shards.md#where-spaces-go
//# Data, owner and usage stay the same, and clients find the new place without
//# a change.
#[test]
fn a_space_moves_with_all_it_holds_and_back() {
    let (mut directory, mut east, mut west) = three();
    let many = two_chunks();
    let later = Lifetime::Until(Deadline::from_millis(1 << 50));
    done(&write(&mut east, many.put_for(SHOP.key(b"z"), "w", later)));
    let before = held(&east);
    let used = |side: &Side| {
        let tenancy = Residence::tenancy(side.ledger.kv(), SHOP).unwrap();
        tenancy.unwrap().usage()
    };
    let usage = used(&east);
    let bytes = usage.stored().bytes();
    assert_eq!((burden(&east).held(), burden(&west).held()), (bytes, 0));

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
    let once = Side {
        ledger: east.ledger.clone(),
        nonce: 0,
        clock: Time::ZERO,
    };
    done(&land(&east, &mut west));
    let came = burden(&west).held();
    assert!((1..bytes).contains(&came), "{came} of {bytes}");
    let unproved = refusal(&learn(&mut directory, &west));
    assert!(unproved.contains("no proof shows t1 moved"), "{unproved}");
    done(&land(&east, &mut west));
    assert!(awaited(&west).unwrap().is_copied(SHOP));
    let more = || WriteBatch::new().put(SHOP.key(b"a"), "1");
    assert!(refusal(&write(&mut west, more())).contains("is not on the shard"));
    done(&let_go(&mut east, &west));
    for side in [&mut east, &mut west] {
        assert!(refusal(&write(side, more())).contains("is not on the shard"));
    }
    done(&land(&east, &mut west));
    assert_eq!(awaited(&west), None);
    assert_eq!(Awaited::all(west.ledger.kv()).unwrap(), [].into());
    assert_eq!((held(&west), used(&west)), (before, usage));
    assert_eq!((burden(&east).held(), burden(&west).held()), (bytes, bytes));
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
    erase(&directory, &mut east, 2);
    assert_eq!((held(&east), burden(&east).held()), (vec![], 0));
    let shop = SHOP.get().to_be_bytes();
    let is_left = {
        let mut left = east.ledger.kv().iter().map(|entry| entry.unwrap().0);
        left.any(|key| key.starts_with(&shop))
    };
    assert!(!is_left, "nor its trail");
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
    bring(&mut west, &mut east);
    assert_eq!(held(&east), holding);
    done(&learn(&mut directory, &east));
    assert_eq!(listed(&directory).opened(), 3, "where it was expected");
    erase(&directory, &mut west, 2);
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
fn a_chunk_from_before_the_space_left_brings_nothing() {
    let (mut directory, mut east, mut west) = three();
    let many = two_chunks();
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
        clock: Time::ZERO,
    };
    assert!(refusal(&land(&early, &mut west)).contains("no proof shows what"));
    bring(&mut east, &mut west);
    assert_eq!(held(&west), held(&east));
}

//= docs/shared-shards.md#where-spaces-go
//# A steward can move one at any time
#[test]
fn only_a_steward_moves_a_space_and_only_to_a_shared_shard() {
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
    bring(&mut east, &mut west);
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

const GAME: Tenant = Tenant::new(2);
const BLOG: Tenant = Tenant::new(3);

/// Has each of `uses` write as often as it says from the start of `minute` of
/// the clock of `side`, once a second, and lets that minute pass.
fn strain(side: &mut Side, minute: u64, uses: [(Tenant, usize); 2]) {
    let writers = uses.map(|(tenant, times)| iter::repeat_n(tenant, times));
    for (second, tenant) in (minutes(minute)..).zip(writers.into_iter().flatten()) {
        side.clock = seconds(second);
        let batch = WriteBatch::new().put(tenant.key(b"k"), "v");
        done(&write(side, batch));
    }
    side.clock = seconds(minutes(minute.saturating_add(1)));
}

/// The directory, `EAST`, which holds three spaces, on which `SHOP` and
/// `GAME` wrote so often in the second minute of its clock, all past their
/// shares, of 60 times they might have, and `WEST`, which holds none.
fn strained(shop: usize, game: usize) -> (Side, Side, Side) {
    let (mut directory, mut east) = sides();
    let shared = Shared::new(DIRECTORY).on(Quota::new(0, 1));
    east.ledger = east.ledger.ruled(Arc::new(shared));
    for (place, name) in (0..).zip(["shop", "game", "blog"]) {
        let open = Ask::Open(name.parse().unwrap());
        done(&ask(&mut directory, &open, None));
        run(&directory, &mut east, place);
    }
    done(&share(&mut directory, WEST));
    strain(&mut east, 1, [(SHOP, shop), (GAME, game)]);
    let mut west = sharing(WEST, EAST);
    west.clock = east.clock;
    (directory, east, west)
}

/// What `side` says it carries: of its last minute, if one passed.
fn burden(side: &Side) -> Burden {
    let held = side.ledger.kv().get(Burden::KEY).unwrap();
    Burden::read(held.as_deref(), side.clock.max(seconds(60))).unwrap()
}

/// Has the directory relieve the shard of `busy` by that of `idle`, as each
/// proves how busy it is.
fn relieve(directory: &mut Side, busy: &Side, idle: &Side) -> Settled {
    let [from, to] = [busy, idle].map(|side| side.ledger.shard().id());
    let ask = Ask::Relieve(from, to).to_bytes().unwrap();
    let proofs = [busy, idle].map(|side| side.proof(Burden::KEY));
    directory.settle(&owner(), ask, proofs)
}

fn unrelieved(settled: &Settled) {
    let why = refusal(settled);
    assert!(why.contains("no proof shows that s"), "{why}");
}

//= docs/shared-shards.md#where-spaces-go
//# When 80% of the shared units were used over a minute, the space that used
//# the most of them moves to the shard with the most to spare
#[test]
fn the_busiest_space_of_a_busy_shard_moves_to_an_idle_one() {
    let (mut directory, mut east, mut west) = strained(30, 18);
    unrelieved(&relieve(&mut directory, &west, &east));
    let without = Ask::Relieve(EAST, WEST);
    unrelieved(&ask(&mut directory, &without, None));
    unrelieved(&ask(
        &mut directory,
        &without,
        Some(east.proof(Burden::KEY)),
    ));
    done(&relieve(&mut directory, &east, &west));
    assert!(matches!(listed(&directory).phase(), Phase::Moving(to) if to.to() == WEST));

    // Until it settled, what the same minute or the next few tell moves none.
    unrelieved(&relieve(&mut directory, &east, &west));
    run(&directory, &mut west, 0);
    run(&directory, &mut east, 3);
    bring(&mut east, &mut west);
    done(&learn(&mut directory, &west));
    strain(&mut east, 4, [(GAME, 30), (BLOG, 18)]);
    for minute in [5, 6] {
        west.clock = seconds(minutes(minute));
        unrelieved(&relieve(&mut directory, &east, &west));
    }
    strain(&mut east, 5, [(GAME, 30), (BLOG, 18)]);
    west.clock = seconds(minutes(5));
    unrelieved(&relieve(&mut directory, &east, &west));
    west.clock = east.clock;
    done(&relieve(&mut directory, &east, &west));
    let game = Tenants::listed(directory.ledger.kv(), GAME).unwrap();
    assert!(matches!(game.unwrap().phase(), Phase::Moving(_)));
}

//= docs/shared-shards.md#where-spaces-go
//# When 80% of the shared units were used over a minute, the space that used
//# the most of them moves to the shard with the most to spare
#[test]
fn a_shard_is_relieved_when_it_is_busy_and_that_helps() {
    // Busy from four fifths of what it might do, and helped when the other
    // is then under three quarters of its strain.
    let cases = [
        (30, 17, false),
        (30, 18, true),
        (36, 12, true),
        (37, 11, false),
        (48, 0, false),
    ];
    for (shop, game, is_relieved) in cases {
        let (mut directory, east, west) = strained(shop, game);
        let strains = [&east, &west].map(|side| (side.ledger.shard().id(), burden(side)));
        let [all, most] = [shop + game, shop].map(|used| u64::try_from(used).unwrap());
        assert_eq!(strains[0].1.strain().units(), all);
        assert_eq!(strains[0].1.strain().most(), Some((SHOP, most)));
        let sharers = Tenants::sharers(directory.ledger.kv()).unwrap();
        assert_eq!(sharers, [(EAST, Taking::Any), (WEST, Taking::Any)]);
        let relief = Tenants::relief(&strains);
        assert_eq!(relief, is_relieved.then_some((EAST, WEST)), "{shop} {game}");
        let settled = relieve(&mut directory, &east, &west);
        if is_relieved {
            done(&settled);
        } else {
            unrelieved(&settled);
        }
    }
}

#[test]
fn a_shard_is_relieved_by_what_both_say_of_about_the_same_minute() {
    for (at, is_relieved) in [(60, false), (119, false), (180, true), (240, false)] {
        let (mut directory, east, mut west) = strained(30, 18);
        west.clock = seconds(at);
        let settled = relieve(&mut directory, &east, &west);
        if is_relieved {
            done(&settled);
        } else {
            unrelieved(&settled);
        }
    }
    // Two minutes later it says nothing of that one.
    let (mut directory, mut east, mut west) = strained(30, 18);
    east.clock = seconds(180);
    west.clock = seconds(180);
    unrelieved(&relieve(&mut directory, &east, &west));
}

/// Has `side` see to it in `second` that `SHOP` owes.
fn overdue(side: &mut Side, second: u64) -> Settled {
    side.clock = seconds(second);
    side.settle(&owner(), Overdue::new(SHOP).to_bytes(), None)
}

/// Has the directory erase `SHOP` as it ended on `side`, on its proof.
fn lapse(directory: &mut Side, side: &Side) -> Settled {
    ask(
        directory,
        &Ask::Lapse(SHOP),
        Some(side.proof(&SHOP.record())),
    )
}

#[test]
fn a_space_that_nobody_pays_for_is_erased_where_it_is() {
    let (mut directory, _, _) = three();
    // A credit a second for each byte, and for each of the 2048 it counts as
    // itself, and a day to pay what is owed.
    let till = Till::new(
        Principal::of(&steward().verifying_key()),
        Prices::new(1, 1 << 30, 0),
    );
    let paid = Shared::new(DIRECTORY).paid_at(till.erasing_after(1));
    let [mut east, mut west] = [(EAST, WEST), (WEST, EAST)]
        .map(|(here, other)| Side::new(here, &[DIRECTORY, other], Arc::new(paid)));
    run(&directory, &mut east, 0);
    let deposit = Deposit::new(SHOP, Credits::new(20_000)).to_bytes();
    done(&east.settle(&steward(), deposit, None));
    let one = WriteBatch::new().put(SHOP.key(b"a"), "1");
    done(&write(&mut east, one));

    assert_eq!(refusal(&overdue(&mut east, 0)), "t1 is not due");
    let (told, day) = (99, minutes(24 * 60));
    done(&overdue(&mut east, told));
    assert_eq!(
        refusal(&overdue(&mut east, told + day - 1)),
        "t1 is not due"
    );
    let unshown = "no proof shows that t1 ended";
    assert_eq!(refusal(&lapse(&mut directory, &east)), unshown, "it owes");
    let unproved = ask(&mut directory, &Ask::Lapse(SHOP), None);
    assert_eq!(refusal(&unproved), unshown);
    done(&overdue(&mut east, told + day));
    let ended = |side: &Side| Roll::ENDED.of(side.ledger.kv()).unwrap();
    assert_eq!(ended(&east), [SHOP].into());

    // A steward moves it meanwhile: it ended there, too.
    done(&shift(&mut directory, WEST));
    let moving = refusal(&lapse(&mut directory, &east));
    assert_eq!(moving, "t1 is still moving");
    run(&directory, &mut west, 0);
    run(&directory, &mut east, 1);
    bring(&mut east, &mut west);
    assert_eq!(ended(&west), [SHOP].into());
    done(&learn(&mut directory, &west));
    assert_eq!(refusal(&lapse(&mut directory, &east)), unshown, "it left");
    run(&directory, &mut east, 2);
    assert_eq!(ended(&east), [].into());
    done(&learn(&mut directory, &east));

    done(&lapse(&mut directory, &west));
    assert_eq!(listed(&directory).phase(), Phase::Erasing(1));
    assert_eq!(Phase::Erasing(1).to_string(), "erasing");
    let again = refusal(&lapse(&mut directory, &west));
    assert_eq!(again, "t1 is being erased already");
    run(&directory, &mut west, 1);
    assert_eq!((held(&west), ended(&west)), (vec![], [].into()));
    done(&learn(&mut directory, &west));
    assert_eq!(Tenants::listed(directory.ledger.kv(), SHOP).unwrap(), None);
}

/// Has the directory take note of what `side` proves to carry.
fn weigh(directory: &mut Side, side: &Side) -> Settled {
    let shard = side.ledger.shard().id();
    let is_news = Tenants::is_news(directory.ledger.kv(), shard, burden(side)).unwrap();
    let settled = ask(directory, &Ask::Weigh(shard), Some(side.proof(Burden::KEY)));
    let is_noted = matches!(settled, Settled::Applied(_));
    assert_eq!(is_news, is_noted, "{settled:?}");
    settled
}

/// That what a shard says is no news.
fn is_old(settled: &Settled) {
    let why = refusal(settled);
    assert!(
        why.contains("no proof shows anything new of what s"),
        "{why}"
    );
}

/// Where the directory opens the next space, by this name.
fn opens(directory: &mut Side, name: &str) -> ShardId {
    let name = name.parse().unwrap();
    done(&ask(directory, &Ask::Open(name), None));
    let kv = directory.ledger.kv();
    let (_, listed) = Tenants::first(kv, 99).unwrap().pop().unwrap();
    listed.shard()
}

/// The directory and the shards it opens spaces on, `EAST`, where `SHOP`
/// is, and `WEST`, which hold 1000 bytes each.
fn small() -> [Side; 3] {
    let (mut directory, _, _) = three();
    let small = Shared::new(DIRECTORY).on(Quota::new(0, 9).holding_in_all(1000));
    let [mut east, mut west] = [(EAST, WEST), (WEST, EAST)]
        .map(|(here, other)| Side::new(here, &[DIRECTORY, other], Arc::new(small)));
    run(&directory, &mut east, 0);
    assert_eq!(opens(&mut directory, "game"), WEST, "the emptiest");
    run(&directory, &mut west, 0);
    [directory, east, west]
}

/// Has `tenant` hold `bytes` on `side`, in one key, in `minute` of its clock,
/// and lets that minute pass.
fn fill(side: &mut Side, tenant: Tenant, (bytes, minute): (u64, u64)) {
    side.clock = seconds(minutes(minute));
    let key = tenant.key(b"k");
    done(&write(side, WriteBatch::new().put(key.clone(), "")));
    let more = bytes.checked_sub(burden(side).held()).unwrap();
    let more = more.try_into().unwrap();
    done(&write(side, WriteBatch::new().put(key, "v".repeat(more))));
    assert_eq!(burden(side).held(), bytes, "filled");
    side.clock = seconds(minutes(minute.saturating_add(1)));
}

//= docs/shared-shards.md#where-spaces-go
//# New spaces go to the shard that has the fewest, among those filled to less
//# than 85%.
#[test]
fn a_space_opens_on_no_shard_that_is_nearly_full() {
    let [mut directory, mut east, mut west] = small();
    fill(&mut east, SHOP, (100, 1));
    let roomy = east.proof(Burden::KEY);
    fill(&mut east, SHOP, (849, 2));
    is_old(&weigh(&mut directory, &east));
    fill(&mut east, SHOP, (850, 3));
    let unproved = ask(&mut directory, &Ask::Weigh(EAST), None);
    is_old(&unproved);
    done(&weigh(&mut directory, &east));
    is_old(&weigh(&mut directory, &east));
    // The first of two that have as many, but for that.
    assert_eq!(opens(&mut directory, "blog"), WEST);
    assert_eq!(opens(&mut directory, "news"), WEST);

    // What it said before that, or says of the same minute, is too old.
    is_old(&ask(&mut directory, &Ask::Weigh(EAST), Some(roomy)));
    let less = WriteBatch::new().put(SHOP.key(b"k"), "");
    done(&write(&mut east, less));
    is_old(&weigh(&mut directory, &east));
    fill(&mut east, SHOP, (800, 5));
    is_old(&weigh(&mut directory, &east));
    fill(&mut west, GAME, (900, 1));
    done(&weigh(&mut directory, &west));
    let open = Ask::Open("wiki".parse().unwrap());
    let crowded = refusal(&ask(&mut directory, &open, None));
    assert_eq!(crowded, "every shard that takes spaces is nearly full");

    fill(&mut east, SHOP, (799, 6));
    done(&weigh(&mut directory, &east));
    assert_eq!(opens(&mut directory, "wiki"), EAST);
    let away = Ask::Weigh(ShardId::new(77));
    let unshared = ask(&mut directory, &away, Some(east.proof(Burden::KEY)));
    assert_eq!(refusal(&unshared), "s77 is not shared");
}

#[test]
fn a_space_opens_on_a_busy_shard_only_while_the_others_are_too() {
    // Of 60 units a minute.
    for (used, is_busy) in [(47, false), (48, true)] {
        let (mut directory, east, _) = strained(used, 0);
        let weighed = weigh(&mut directory, &east);
        if is_busy {
            done(&weighed);
        } else {
            is_old(&weighed);
        }
    }
    let (mut directory, mut east, mut west) = strained(48, 0);
    done(&weigh(&mut directory, &east));
    for name in ["news", "wiki", "chat", "mail"] {
        assert_eq!(opens(&mut directory, name), WEST, "{name}");
    }
    let shared = Shared::new(DIRECTORY).on(Quota::new(0, 1));
    west.ledger = west.ledger.ruled(Arc::new(shared));
    run(&directory, &mut west, 0);
    let news = Tenant::new(4);
    strain(&mut west, 2, [(news, 48), (news, 0)]);
    done(&weigh(&mut directory, &west));
    assert_eq!(
        opens(&mut directory, "maps"),
        EAST,
        "the fewest of the busy"
    );

    strain(&mut east, 3, [(SHOP, 30), (GAME, 0)]);
    is_old(&weigh(&mut directory, &east));
    strain(&mut east, 4, [(SHOP, 29), (GAME, 0)]);
    done(&weigh(&mut directory, &east));
    strain(&mut west, 4, [(news, 29), (news, 0)]);
    done(&weigh(&mut directory, &west));
    strain(&mut east, 5, [(SHOP, 40), (GAME, 0)]);
    is_old(&weigh(&mut directory, &east));
}

#[test]
fn a_shard_is_not_relieved_by_one_that_is_nearly_full() {
    for (bytes, is_relieved) in [(849, true), (850, false)] {
        let (mut directory, east, _) = strained(30, 18);
        let small = Shared::new(DIRECTORY).on(Quota::new(0, 9).holding_in_all(1000));
        let mut west = Side::new(WEST, &[DIRECTORY, EAST], Arc::new(small));
        assert_eq!(opens(&mut directory, "news"), WEST);
        run(&directory, &mut west, 0);
        fill(&mut west, Tenant::new(4), (bytes, 1));
        let burdens = [&east, &west].map(|side| (side.ledger.shard().id(), burden(side)));
        let relief = Tenants::relief(&burdens);
        assert_eq!(relief, is_relieved.then_some((EAST, WEST)), "{bytes}");
        let settled = relieve(&mut directory, &east, &west);
        if is_relieved {
            done(&settled);
        } else {
            unrelieved(&settled);
        }
    }
}

/// Has the directory move `tenant` from the shard of `laden` to that of
/// `roomy`, as both prove what they hold.
fn unload(directory: &mut Side, (laden, roomy): (&Side, &Side), tenant: Tenant) -> Settled {
    let ask = Ask::Unload(tenant, roomy.ledger.shard().id());
    let proofs = [
        laden.proof(Burden::KEY),
        laden.proof(&tenant.record()),
        roomy.proof(Burden::KEY),
    ];
    directory.settle(&owner(), ask.to_bytes().unwrap(), proofs)
}

/// What `east` and `west` say they carry.
fn burdens(east: &Side, west: &Side) -> [(ShardId, Burden); 2] {
    [east, west].map(|side| (side.ledger.shard().id(), burden(side)))
}

fn stays(settled: &Settled, tenant: Tenant) {
    let why = format!("no proof shows that {tenant} is to make room by moving");
    assert_eq!(refusal(settled), why, "stays");
}

/// `EAST` holds 900 of its 1000 bytes: `SHOP` 200 of them, `BLOG` 40 and
/// `NEWS` the rest.
fn laden() -> [Side; 3] {
    let [mut directory, mut east, mut west] = small();
    let opened = ["blog", "wiki", "news"].map(|name| opens(&mut directory, name));
    assert_eq!(opened, [EAST, WEST, EAST], "in turn");
    run(&directory, &mut east, 1);
    run(&directory, &mut east, 2);
    for (tenant, all) in [(SHOP, 200), (BLOG, 240), (NEWS, 900)] {
        fill(&mut east, tenant, (all, 1));
    }
    west.clock = east.clock;
    [directory, east, west]
}

const NEWS: Tenant = Tenant::new(5);

//= docs/shared-shards.md#where-spaces-go
//# the smallest that brings the shard below 80%, if the other shard stays
//# below 80% too
#[test]
fn a_space_moves_off_a_shard_that_is_about_to_be_full() {
    let [mut directory, mut east, mut west] = laden();
    let between = Tenants::unloading(&burdens(&east, &west)).unwrap();
    assert_eq!(<[_; 2]>::from(between), burdens(&east, &west));
    stays(&unload(&mut directory, (&east, &east), SHOP), SHOP);
    stays(&unload(&mut directory, (&east, &west), GAME), GAME);
    let without = ask(&mut directory, &Ask::Unload(SHOP, WEST), None);
    stays(&without, SHOP);
    done(&unload(&mut directory, (&east, &west), SHOP));
    assert!(matches!(listed(&directory).phase(), Phase::Moving(to) if to.to() == WEST));

    // Until it settled, none goes after it.
    stays(&unload(&mut directory, (&east, &west), BLOG), BLOG);
    run(&directory, &mut west, 1);
    run(&directory, &mut west, 2);
    run(&directory, &mut east, 3);
    let awaited = awaited(&west).unwrap();
    assert_eq!(awaited.by().other(), EAST);
    bring(&mut east, &mut west);
    done(&learn(&mut directory, &west));
    assert_eq!(burden(&west).held(), 200);
    run(&directory, &mut east, 4);
    assert_eq!(burden(&east).held(), 700);
    assert_eq!(Tenants::unloading(&burdens(&east, &west)), None);
}

//= docs/shared-shards.md#where-spaces-go
//# the smallest that brings the shard below 80%, if the other shard stays
//# below 80% too
#[test]
fn a_shard_makes_room_from_nine_tenths_where_there_is_ample() {
    // What EAST holds, and WEST, of 1000 bytes each; SHOP holds all of EAST.
    let cases = [
        ((899, 50), false),
        ((900, 50), true),
        ((900, 799), true),
        ((900, 800), false),
    ];
    for ((shop, game), is_laden) in cases {
        let [mut directory, mut east, mut west] = small();
        fill(&mut east, SHOP, (shop, 1));
        fill(&mut west, GAME, (game, 1));
        let between = Tenants::unloading(&burdens(&east, &west));
        assert_eq!(between.is_some(), is_laden, "{shop} {game}");
        let settled = unload(&mut directory, (&east, &west), SHOP);
        // As much as all of it finds no ample room.
        stays(&settled, SHOP);
    }
    // SHOP holds 200 bytes: WEST is to be under 800 with them.
    for (game, is_moved) in [(599, true), (600, false)] {
        let [mut directory, east, mut west] = laden();
        fill(&mut west, GAME, (game, 1));
        let settled = unload(&mut directory, (&east, &west), SHOP);
        if is_moved {
            done(&settled);
        } else {
            stays(&settled, SHOP);
        }
    }
}

//= docs/shared-shards.md#where-spaces-go
//# the smallest that brings the shard below 80%, if the other shard stays
//# below 80% too
#[test]
fn the_least_that_makes_ample_room_moves() {
    let [_, east, west] = laden();
    let [(_, full), (_, empty)] = burdens(&east, &west);
    let lightest = |held: &[(Tenant, u64)]| Tenants::lightest((full, empty), held);
    let all = [(SHOP, 200), (BLOG, 40), (NEWS, 660), (GAME, 101)];
    assert_eq!(lightest(&all), Some(GAME), "under 800 without it");
    let short = [(BLOG, 40), (GAME, 100), (NEWS, 800), (SHOP, 0)];
    assert_eq!(lightest(&short), Some(GAME), "the most that fits");
    assert_eq!(lightest(&[(NEWS, 800), (SHOP, 0)]), None);
}

#[test]
fn the_directory_tells_some_of_those_that_stay_on_a_shard_each_turn() {
    let [mut directory, east, west] = laden();
    let staying = |side: &Side, slice| Tenants::staying(side.ledger.kv(), EAST, slice).unwrap();
    assert_eq!(staying(&directory, (7, 9)), [SHOP, BLOG, NEWS]);
    let turns = [0, 1, 2].map(|turn| staying(&directory, (turn, 2)));
    assert_eq!(turns, [vec![SHOP, BLOG], vec![NEWS], vec![SHOP, BLOG]]);
    assert_eq!(staying(&directory, (1, 0)), [BLOG], "one at least");
    done(&unload(&mut directory, (&east, &west), SHOP));
    assert_eq!(staying(&directory, (0, 9)), [BLOG, NEWS], "one leaves");
    let none = Tenants::staying(directory.ledger.kv(), DIRECTORY, (3, 2)).unwrap();
    assert_eq!(none, []);
}

/// Has the directory ask for `tenant` to have `to` to itself.
fn reserve(directory: &mut Side, tenant: Tenant, to: ShardId) -> Settled {
    let ask = Ask::Reserve(tenant, to).to_bytes().unwrap();
    directory.settle(&steward(), ask, None)
}

/// Has the directory place spaces on `shard`, of which it is told where
/// it stands if it was not.
fn share(directory: &mut Side, shard: ShardId) -> Settled {
    if stands(directory, shard).is_none() {
        done(&stand(directory, shard, &standing(shard, 0, &MEMBERS)));
    }
    let ask = Ask::Share(shard).to_bytes().unwrap();
    directory.settle(&steward(), ask, None)
}

//= docs/shared-shards.md#give-a-space-a-shard-of-its-own
//# After that no other space can be opened on shard 93 or moved to it, and the
//# nodes do not move this one away by themselves.
#[test]
fn a_space_has_the_shard_reserved_for_it_to_itself() {
    let (mut directory, mut east) = sides();
    let mut west = sharing(WEST, EAST);
    assert_eq!(opens(&mut directory, "shop"), EAST);
    run(&directory, &mut east, 0);
    done(&write(
        &mut east,
        WriteBatch::new().put(SHOP.key(b"a"), "v"),
    ));
    let mine = Ask::Reserve(SHOP, WEST);
    assert!(refusal(&ask(&mut directory, &mine, None)).contains("no steward"));
    // The directory places none on it before that, nor knows where it stands.
    let astray = reserve(&mut directory, SHOP, WEST);
    assert_eq!(refusal(&astray), "nobody said where s4 stands");
    let west_stands = standing(WEST, 0, &MEMBERS);
    done(&stand(&mut directory, WEST, &west_stands));
    done(&reserve(&mut directory, SHOP, WEST));
    let again = reserve(&mut directory, SHOP, WEST);
    assert!(refusal(&again).contains("t1 is still moving"), "{again:?}");
    run(&directory, &mut east, 1);
    run(&directory, &mut west, 0);
    bring(&mut east, &mut west);
    done(&learn(&mut directory, &west));
    assert_eq!(listed(&directory).shard(), WEST);
    assert_eq!(held(&west), held(&east), "all it held");
    done(&reserve(&mut directory, SHOP, WEST));

    // The others go on where they shared it, though more are there.
    for name in ["game", "blog"] {
        assert_eq!(opens(&mut directory, name), EAST, "{name}");
    }
    let sharers = Tenants::sharers(directory.ledger.kv()).unwrap();
    assert_eq!(sharers, [(EAST, Taking::Any), (WEST, Taking::Only(SHOP))]);
    let moved = Ask::Move(GAME, WEST).to_bytes().unwrap();
    let moved = directory.settle(&steward(), moved, None);
    assert_eq!(refusal(&moved), "s4 is reserved for t1");
    let taken = reserve(&mut directory, GAME, WEST);
    assert_eq!(refusal(&taken), "s4 holds other spaces");
    assert_eq!(
        refusal(&share(&mut directory, WEST)),
        "s4 is reserved for t1"
    );

    // Once it left, it may come back, or others may go there.
    run(&directory, &mut east, 2);
    done(&learn(&mut directory, &east));
    done(&shift(&mut directory, EAST));
    let leaving = reserve(&mut directory, GAME, WEST);
    assert_eq!(refusal(&leaving), "s4 holds other spaces");
    for place in 3..=5 {
        run(&directory, &mut east, place);
    }
    run(&directory, &mut west, 1);
    bring(&mut west, &mut east);
    done(&learn(&mut directory, &east));
    run(&directory, &mut west, 2);
    done(&learn(&mut directory, &west));
    assert_eq!(listed(&directory).shard(), EAST);
    let mut other = directory.clone();
    done(&reserve(&mut other, GAME, WEST));
    done(&shift(&mut directory.clone(), WEST));
    done(&share(&mut directory, WEST));
    let shared = share(&mut directory, WEST);
    assert_eq!(refusal(&shared), "s4 is shared already");
    assert_eq!(opens(&mut directory, "news"), WEST);
}

#[test]
fn a_shard_is_reserved_where_no_other_space_is_or_is_to_be() {
    let (mut directory, _, _) = three();
    let unlisted = reserve(&mut directory, GAME, WEST);
    assert_eq!(refusal(&unlisted), "t2 is not listed");
    // Alone on it already, it stays there, and is asked nothing.
    let mut alone = directory.clone();
    done(&reserve(&mut alone, SHOP, EAST));
    assert_eq!(listed(&alone).phase(), Phase::Open);
    assert_eq!(listed(&alone).shard(), EAST);
    let asked = Tenants::errand(alone.ledger.kv(), EAST, 1).unwrap();
    assert_eq!(asked, None);
    assert_eq!(opens(&mut alone, "game"), WEST);
    assert_eq!(opens(&mut alone, "blog"), WEST);

    assert_eq!(opens(&mut directory, "game"), WEST);
    for (tenant, to) in [(SHOP, WEST), (GAME, EAST)] {
        let taken = reserve(&mut directory, tenant, to);
        assert!(refusal(&taken).contains("holds other spaces"));
    }
    // One on its way there is to be there.
    done(&shift(&mut directory, WEST));
    let expected = reserve(&mut directory, GAME, WEST);
    assert_eq!(refusal(&expected), "s4 holds other spaces");
}

#[test]
fn none_opens_where_every_shard_is_reserved() {
    let (mut directory, _) = sides();
    assert_eq!(opens(&mut directory, "shop"), EAST);
    done(&reserve(&mut directory, SHOP, EAST));
    let open = Ask::Open("game".parse().unwrap());
    let homeless = ask(&mut directory, &open, None);
    assert_eq!(refusal(&homeless), "no shard takes spaces");
}

#[test]
fn a_reserved_shard_neither_relieves_others_nor_is_relieved() {
    let (mut directory, east, west) = strained(30, 18);
    let mut shared = directory.clone();
    done(&reserve(&mut directory, BLOG, WEST));
    unrelieved(&relieve(&mut directory, &east, &west));
    done(&relieve(&mut shared, &east, &west));
}

//= docs/shared-shards.md#give-a-space-a-shard-of-its-own
//# After that no other space can be opened on shard 93 or moved to it, and the
//# nodes do not move this one away by themselves.
#[test]
fn a_reserved_shard_that_is_full_keeps_its_space() {
    // WEST has room for all SHOP holds, which fills its own shard.
    let (mut directory, _, _) = three();
    let [small, large] = [1000, 9000].map(|bytes| {
        let quota = Quota::new(0, 9).holding_in_all(bytes);
        Arc::new(Shared::new(DIRECTORY).on(quota))
    });
    let mut east = Side::new(EAST, &[DIRECTORY, WEST], small);
    let mut west = Side::new(WEST, &[DIRECTORY, EAST], large);
    run(&directory, &mut east, 0);
    assert_eq!(opens(&mut directory, "game"), WEST);
    run(&directory, &mut west, 0);
    fill(&mut east, SHOP, (900, 1));
    fill(&mut west, GAME, (100, 1));
    let mut shared = directory.clone();
    done(&unload(&mut shared, (&east, &west), SHOP));
    done(&reserve(&mut directory, SHOP, EAST));
    stays(&unload(&mut directory, (&east, &west), SHOP), SHOP);
    is_old(&weigh(&mut directory, &east));
}

/// Where `shard` stands in `epoch`, in the hands of `members`.
fn standing(shard: ShardId, epoch: u64, members: &[u64]) -> Standing {
    let change = change(epoch, members);
    let domain = vouchers(shard).domain();
    let vouchers = Vouchers::new(Epoch::new(epoch), committee(members), domain);
    Standing::new(vouchers, change.peers().clone())
}

/// Has a steward say that `shard` stands so.
fn stand(directory: &mut Side, shard: ShardId, standing: &Standing) -> Settled {
    let ask = Ask::Stand(shard, Box::new(standing.clone()));
    directory.settle(&steward(), ask.to_bytes().unwrap(), None)
}

/// Has whoever say that `signers` handed `shard` on to `members` in `epoch`.
fn succeed(
    directory: &mut Side,
    shard: ShardId,
    (epoch, members): (u64, &[u64]),
    signers: &[u64],
) -> Settled {
    let next = change(epoch, members);
    let domain = stands(directory, shard).map(|standing| standing.vouchers().domain());
    let domain = domain.unwrap_or_else(|| vouchers(shard).domain());
    let succession = closed(next, domain, signers);
    ask(directory, &Ask::Succeed(shard, Box::new(succession)), None)
}

/// Where the directory says that `shard` stands.
fn stands(directory: &Side, shard: ShardId) -> Option<Standing> {
    standings::of(directory.ledger.kv(), shard).unwrap()
}

//= docs/shared-shards.md#set-it-up
//# The directory then also records the committee of shard 91 and its
//# addresses, and follows it when it changes.
#[test]
fn a_directory_tells_where_a_shard_stands_as_its_committees_hand_it_on() {
    let (mut directory, _, _) = three();
    let newer = [12, 13, 14, 15];
    let first = standing(EAST, 0, &MEMBERS);
    let early = succeed(&mut directory, NORTH, (1, &newer), &MEMBERS);
    let sharing = Ask::Share(NORTH).to_bytes().unwrap();
    let sharing = directory.settle(&steward(), sharing, None);
    for untold in [early, sharing] {
        assert_eq!(refusal(&untold), "nobody said where s5 stands");
    }
    assert_eq!(stands(&directory, NORTH), None);

    assert_eq!(stands(&directory, EAST), Some(first.clone()));
    // Too few of the committee, or the next one but one, hand nothing on.
    for (epoch, signers) in [(1, &MEMBERS[..2]), (2, &MEMBERS[..])] {
        let refused = succeed(&mut directory, EAST, (epoch, &newer), signers);
        assert!(refusal(&refused).starts_with("the committee before did not hand s3 on so: "));
    }
    assert_eq!(stands(&directory, EAST), Some(first));

    let goes_on = |told: &mut Side, epoch, members: &[u64], signers: &[u64]| {
        done(&succeed(told, EAST, (epoch, members), signers));
        let now = stands(told, EAST).unwrap();
        assert_eq!(now.epoch(), Epoch::new(epoch));
        assert_eq!(now.vouchers().committee(), &committee(members));
        assert_eq!(now.peers(), change(epoch, members).peers());
        now
    };
    let _second = goes_on(&mut directory, 1, &newer, &MEMBERS);
    // It is the newer committee that hands it on from there.
    let third = goes_on(&mut directory, 2, &MEMBERS, &newer);

    let west = standing(WEST, 0, &MEMBERS);
    let all = standings::all(directory.ledger.kv()).unwrap();
    assert_eq!(all, [(EAST, third), (WEST, west)]);
}

//= docs/shared-shards.md#set-it-up
//# Once it holds one, not even the steward can replace its committee.
#[test]
fn no_steward_puts_another_committee_under_spaces_that_are_there() {
    let (mut directory, _, _) = three();
    let [first, other] = [&MEMBERS, &[21, 22, 23, 24]].map(|members| standing(EAST, 0, members));
    let stranger = Ask::Stand(NORTH, Box::new(first.clone()));
    let stranger = ask(&mut directory, &stranger, None);
    assert_eq!(stands(&directory, NORTH), None, "{stranger:?}");
    // SHOP is on EAST.
    let taken = stand(&mut directory, EAST, &other);
    let why = "s3 stands somewhere already, and holds spaces";
    assert_eq!(refusal(&taken), why);
    assert_eq!(stands(&directory, EAST), Some(first));
}

//= docs/shared-shards.md#set-it-up
//# correct it with `tenant 90 stand 91` before the shard holds a space
#[test]
fn a_steward_corrects_where_a_shard_stands_until_a_space_is_on_its_way() {
    let (mut directory, _, _) = three();
    let [first, other] = [&MEMBERS, &[21, 22, 23, 24]].map(|members| standing(WEST, 0, members));
    done(&stand(&mut directory, WEST, &other));
    done(&stand(&mut directory, WEST, &first));
    // One on its way there is as good as there.
    done(&shift(&mut directory, WEST));
    let taken = stand(&mut directory, WEST, &other);
    assert!(refusal(&taken).ends_with("holds spaces"));
    assert_eq!(stands(&directory, WEST), Some(first));
}

/// What `follower` makes of what `directory` lists for it, on the word of
/// `members`, who decide in `domain`.
fn follow(
    follower: &mut Side,
    directory: &Side,
    (members, domain): (&[u64], oleaph_bft::Domain),
) -> Settled {
    let here = follower.ledger.shard().id();
    let quorum: Vec<_> = members.iter().copied().take(3).collect();
    let signing = voting(&committee(members), &quorum);
    let listed = listing(&directory.ledger, here, signing, domain);
    follower.take(&listed.order().unwrap())
}

//= docs/shared-shards.md#set-it-up
//# The shared shards learn each other's committees from the directory too
#[test]
fn the_shards_of_a_directory_believe_each_other_as_it_tells() {
    let (mut directory, _, _) = three();
    let newer = [12, 13, 14, 15];
    // It believes no one but the directory, nor knows of the others.
    let mut west = sharing(WEST, DIRECTORY);
    let follows = west.ledger.terms().clone().with(Setting::Follow(DIRECTORY));
    west.ledger = west.ledger.on(follows).listed(Arc::new(Listings::new()));
    let domain = vouchers(DIRECTORY).domain();
    let believes = |side: &Side, shard| side.ledger.terms().believes(shard).cloned();

    let own = standing(DIRECTORY, 0, &MEMBERS);
    done(&stand(&mut directory, DIRECTORY, &own));
    let taken = follow(&mut west, &directory, (&MEMBERS, domain));
    assert_eq!(taken, Settled::Listed(3, Vec::new()));
    assert_eq!(believes(&west, EAST), Some(vouchers(EAST)));
    let stale = follow(&mut west, &directory, (&MEMBERS, domain));
    assert!(matches!(stale, Settled::Unlisted(_)), "nothing new");

    // Another committee decides the directory from here, which has yet to say
    // so of itself, and says where a shard went on to first.
    let handed = closed(change(1, &newer), domain, &MEMBERS);
    let mut bytes = Vec::new();
    handed.encode(&mut bytes).unwrap();
    let now = handed.follow(&vouchers(DIRECTORY)).unwrap();
    done(&succeed(&mut directory, EAST, (1, &newer), &MEMBERS));
    let on = (newer.as_slice(), now.domain());
    let early = follow(&mut west, &directory, on);
    assert!(
        matches!(early, Settled::Unlisted(_)),
        "not whom it believes"
    );
    let succeeded = west.take(&Order::Succeed(bytes));
    assert_eq!(succeeded, Settled::Succeeded(Epoch::new(1)));
    let later = follow(&mut west, &directory, on);
    assert_eq!(later, Settled::Listed(4, Vec::new()));
    let east = stands(&directory, EAST).unwrap();
    assert_eq!(believes(&west, EAST).as_ref(), Some(east.vouchers()));
    assert_eq!(
        believes(&west, DIRECTORY),
        Some(now),
        "whom the directory was handed to, not whom it still tells of"
    );
}
