//! Handovers of keys between two shards, as the registry goes on with
//! them: opened with both committees' consent, followed by both shards,
//! and settled by a proof of the giver's state.

use std::sync::Arc;

use oleaph_bft::dag::Applied as Said;
use oleaph_bft::{
    Addressee, Certified, Claim, Committee, Conveyance, Domain, Grounds, Ingress, Ledger, Nonce,
    Order, Rejection, Setting, Settled, SignedIngress, Terms, Time,
};
use oleaph_consensus::NodeId;
use oleaph_crypto::Principal;
use oleaph_meta::global::{
    Between, ConveyanceCertificate, Finding, Found, Listings, Mutation, Refusal, Registry, Side,
    Step,
};
use oleaph_shard::{Applied, Manifest, Shard, ShardId, ShardState, SpaceId};
use oleaph_storage::group::Slot;
use oleaph_storage::{
    Command, Contents, Deadline, Decide, Decision, Draft, End, Hand, Handing, KvState, Moments,
    Outcome, Outline, Part, Passage, Prepare, Primary, Span, Version, Way,
};

use super::fixture::{attested, committee, heirs, key, signed, voted, voting};
use super::{Meta, domain_of, ledger_to_split, listed, refused, splitting};

const GIVER: ShardId = ShardId::new(7);
const TAKER: ShardId = ShardId::new(10);
const SPACE: SpaceId = SpaceId::new(3);
const MEMBERS: [u64; 4] = [11, 12, 13, 14];
const QUORUM: [u64; 3] = [11, 12, 13];
/// The last moment a part of the handover is prepared at.
const UNTIL: Deadline = Deadline::from_millis(1_000);

fn at(slot: u16) -> Vec<u8> {
    Slot::new(slot).unwrap().start().to_vec()
}

/// The slots 2 and 3.
fn span() -> Span {
    Span::new(at(2), End::Before(at(4))).unwrap()
}

/// The committee of `shard`: the same members, under keys of their own in
/// the taker, which a split of the giver made.
fn decides(shard: ShardId) -> Committee {
    match shard {
        TAKER => heirs(&committee(&MEMBERS)),
        _ => committee(&MEMBERS),
    }
}

/// The split of s7, whose span is in `epoch`, at `at`.
fn splits(epoch: oleaph_shard::Epoch, at: Vec<u8>) -> oleaph_bft::Division {
    oleaph_bft::Division::new(GIVER, epoch, at, heirs(&committee(&MEMBERS)))
}

/// The registry, with space 3 in s7, before slot 8, and s10, from it
/// on.
fn two_shards() -> Meta {
    let (mut meta, domain) = ledger_to_split();
    let next = meta.version().checked_add(1).unwrap();
    let division = splits(oleaph_shard::Epoch::ZERO, at(8));
    let by = signed(&QUORUM, &division.statement(domain));
    let split = Mutation::Split(oleaph_meta::global::DivisionCertificate::new(division, by));
    assert_eq!(meta.make(&split), meta.applied(next), "split");
    meta
}

fn kept(meta: &Meta, shard: ShardId) -> Shard {
    Registry::span(meta.ledger.kv(), shard).unwrap().unwrap()
}

fn open(meta: &Meta, shard: ShardId) -> Option<Conveyance> {
    Registry::conveyance(meta.ledger.kv(), shard).unwrap()
}

/// Slots 2 and 3 from s7 to s10, as the registry holds both, until
/// `until`.
fn conveyance(meta: &Meta, until: Deadline) -> Conveyance {
    Conveyance::new(span(), &kept(meta, GIVER), &kept(meta, TAKER), until).unwrap()
}

/// `conveyance` with the consent of `givers` and `takers`.
fn conveying(conveyance: Conveyance, givers: &[u64], takers: &[u64]) -> Mutation {
    let [by_giver, by_taker] = [(givers, GIVER), (takers, TAKER)].map(|(by, shard)| {
        let committee = decides(shard);
        let statement = conveyance.statement(Domain::of(shard, &committee));
        voted(&committee, by, &statement)
    });
    Mutation::Convey(ConveyanceCertificate::new(conveyance, by_giver, by_taker))
}

/// Records `mutation`.
fn record(meta: &mut Meta, mutation: &Mutation) {
    let next = meta.version().checked_add(1).unwrap();
    let read = Mutation::decode(&mutation.encode().unwrap());
    assert_eq!(read.as_ref(), Ok(mutation), "round trip");
    assert_eq!(meta.make(mutation), meta.applied(next), "recorded");
}

/// A shard that follows the registry, and the nonce of its next command.
struct Party {
    ledger: Ledger,
    nonce: u8,
    now: Time,
}

impl Party {
    /// `shard`, as the registry in `meta` keeps it, with no key.
    fn new(meta: &Meta, shard: ShardId) -> Self {
        let terms = [
            Setting::Prove,
            Setting::Peer(ShardId::META, SpaceId::DEFAULT, super::meta()),
            Setting::Follow(ShardId::META),
        ];
        let terms = terms.into_iter().fold(Terms::first(), Terms::with);
        let state = ShardState::new(kept(meta, shard), KvState::default());
        let mut party = Self {
            ledger: Ledger::new(state)
                .on(terms)
                .listed(Arc::new(Listings::new())),
            nonce: 0,
            now: Time::ZERO,
        };
        party.follow(meta);
        party
    }

    fn order(&mut self, order: &Order) -> Settled {
        let vouchers = self.vouchers();
        let mut settled = self
            .ledger
            .advance(self.now, [order.encode().as_slice()], &vouchers)
            .unwrap();
        settled.remove(0)
    }

    fn vouchers(&self) -> oleaph_bft::Vouchers {
        let shard = self.ledger.shard().id();
        let committee = decides(shard);
        oleaph_bft::Vouchers::new(
            oleaph_bft::Epoch::FIRST,
            committee.clone(),
            Domain::of(shard, &committee),
        )
    }

    /// Takes in what the registry lists.
    fn follow(&mut self, meta: &Meta) {
        let listing = listed(meta, self.ledger.shard().id().get());
        let settled = self.order(&listing.order().unwrap());
        assert!(matches!(settled, Settled::Listed(..)), "{settled:?}");
    }

    /// What becomes of `command`, on `grounds`.
    fn settle(&mut self, command: Command, grounds: Option<&Certified>) -> Settled {
        self.nonce = self.nonce.checked_add(1).unwrap();
        let client = key(99);
        let sender = Principal::of(&client.verifying_key());
        let expiry = Time::new(self.now.get().checked_add(100).unwrap());
        let payload = command.encode().unwrap().payload().to_vec();
        let ingress = Ingress::new(expiry, Nonce::new([self.nonce; 16]), sender, payload);
        let whom = Addressee::new(self.ledger.shard(), &self.vouchers());
        let signed = SignedIngress::sign(&client, &whom, ingress);
        self.order(&match grounds {
            None => Order::Command(signed),
            Some(proof) => {
                let stood_on = Grounds::new(vec![proof.clone()]).unwrap();
                stood_on.order(signed).unwrap()
            }
        })
    }

    fn apply(&mut self, command: Command, grounds: Option<&Certified>) -> Outcome {
        let settled = self.settle(command, grounds);
        let outcome = if let Settled::Applied(Applied::Data(outcome)) = &settled {
            Ok(outcome.clone())
        } else {
            Err(settled)
        };
        outcome.unwrap()
    }

    /// The proof of where `conveyance` stands here, by `signers`.
    fn proof_by(&self, conveyance: &Conveyance, signers: &[u64]) -> Certified {
        let applied = Said::new(self.ledger.height(), self.ledger.attested());
        let vouchers = self.vouchers();
        let signers = voting(vouchers.committee(), signers);
        Certified::new(
            self.ledger.prove(&Claim::Txn(conveyance.id())).unwrap(),
            attested(applied, signers, vouchers.domain()),
        )
    }

    fn proof(&self, conveyance: &Conveyance) -> Certified {
        self.proof_by(conveyance, &[11, 12, 13])
    }
}

fn settling(proof: Certified) -> Mutation {
    Mutation::Settle(Box::new(proof))
}

fn primary() -> Primary {
    Primary::new(SPACE, at(1))
}

/// Has both shards prepare their parts of `conveyance`: the span is
/// empty, so nothing of it is to be sent.
fn prepare(conveyance: &Conveyance, giver: &mut Party, taker: &mut Party) {
    let id = conveyance.id();
    let passage = || Passage::new(id, primary(), conveyance.until(), span());
    let held = [
        taker.apply(Command::Hand(Hand::Open(passage())), None),
        giver.apply(Command::Hand(Hand::Still(passage())), None),
    ];
    for outcome in held {
        assert!(matches!(outcome, Outcome::Committed(_)), "{outcome:?}");
    }
    let state = giver.ledger.reading();
    let manifest = Manifest::of((state.kv(), state.graph()), &span());
    let contents = manifest.unwrap().unwrap().unwrap().contents();
    let part = |way| part(way, contents);
    let parts = [Way::Give, Way::Take].map(|way| part(way).digest().unwrap());
    let outline = Outline::of(parts).unwrap();
    for (party, way) in [(giver, Way::Give), (taker, Way::Take)] {
        let until = conveyance.until();
        let prepare = Prepare::new(id, primary(), until, outline.clone(), part(way));
        let outcome = party.apply(Command::Prepare(prepare), None);
        assert!(matches!(outcome, Outcome::Prepared { .. }), "{outcome:?}");
    }
}

fn part(way: Way, contents: Contents) -> Part {
    let nothing = Draft::new(Version::ZERO).into_part(SPACE);
    nothing.handing(Handing::new(way, span(), contents))
}

/// Decides `conveyance` at the giver, on the taker's proof.
fn commit(conveyance: &Conveyance, giver: &mut Party, taker: &Party) {
    let decision = Decision::Commit(Moments::since(Deadline::from_millis(1)));
    let decide = Decide::new(conveyance.id(), primary(), conveyance.until(), decision);
    let decided = giver.apply(Command::Decide(decide), Some(&taker.proof(conveyance)));
    assert!(matches!(decided, Outcome::Decided(_)), "{decided:?}");
}

/// Whether the registry says `proof` settles what it holds open.
fn settles(meta: &Meta, proof: &Certified) -> Result<bool, Refusal> {
    let standing = meta.standing(GIVER.get()).unwrap();
    Registry::settles(meta.ledger.kv(), proof, &standing)
}

/// Where a client finds the shards of the space.
fn found(meta: &Meta) -> Vec<Shard> {
    let mut finding = Finding::new("ledger".parse().unwrap());
    loop {
        let value = meta.ledger.kv().get(&finding.key()).unwrap();
        let step = finding.read(value.as_deref()).unwrap();
        if let Step::Read(next) = step {
            finding = next;
        } else if let Step::Found(Found::Shards { map, .. }) = step {
            return map.iter().cloned().collect();
        } else {
            return Vec::new();
        }
    }
}

#[test]
fn a_conveyance_the_registry_opens_moves_keys_and_the_giver_s_proof_settles_it() {
    let mut meta = two_shards();
    let conveyance = conveyance(&meta, UNTIL);
    let (from, to) = (kept(&meta, GIVER), kept(&meta, TAKER));
    record(&mut meta, &conveying(conveyance.clone(), &QUORUM, &QUORUM));
    for shard in [GIVER, TAKER] {
        assert_eq!(open(&meta, shard).as_ref(), Some(&conveyance), "{shard}");
    }
    let (mut giver, mut taker) = (Party::new(&meta, GIVER), Party::new(&meta, TAKER));
    let early = giver.proof(&conveyance);
    assert_eq!(settles(&meta, &early), Ok(false), "too early");
    let early = settling(early);
    assert_eq!(meta.make(&early), refused(&Refusal::Undecided(GIVER)));
    prepare(&conveyance, &mut giver, &mut taker);
    commit(&conveyance, &mut giver, &taker);
    let decided = giver.proof(&conveyance);
    assert_eq!(settles(&meta, &decided), Ok(true), "it gave them away");
    let settling = settling(decided.clone());
    record(&mut meta, &settling);
    let again = settles(&meta, &decided);
    assert_eq!(again, Err(Refusal::Settled(GIVER)), "none is open");

    let after = conveyance.handover(&from, &to).unwrap();
    assert_eq!(&kept(&meta, GIVER), after.from());
    assert_eq!(&kept(&meta, GIVER), giver.ledger.shard(), "as it says");
    assert_eq!(&kept(&meta, TAKER), after.to());
    for shard in [GIVER, TAKER] {
        assert_eq!(open(&meta, shard), None, "{shard} is free");
    }
    let mut shards = found(&meta);
    shards.sort_by_key(Shard::id);
    assert_eq!(shards, [after.from().clone(), after.to().clone()]);
    assert_eq!(
        meta.make(&settling),
        refused(&Refusal::Settled(GIVER)),
        "once"
    );

    // The giver goes on, and splits as the registry records.
    let domain = domain_of(7, &MEMBERS);
    let epoch = kept(&meta, GIVER).epoch().get();
    let division = splits(oleaph_shard::Epoch::new(epoch), at(6));
    let by = signed(&QUORUM, &division.statement(domain));
    let split = oleaph_meta::global::DivisionCertificate::new(division, by);
    record(&mut meta, &Mutation::Split(split));
    giver.follow(&meta);
    assert_eq!(giver.ledger.shard(), &kept(&meta, GIVER));
    assert_eq!(found(&meta).len(), 3);
}

#[test]
fn the_registrys_spans_make_the_conveyance_between_two_shards() {
    let meta = two_shards();
    let kv = meta.ledger.kv();
    let read = |shards: (ShardId, ShardId)| {
        let held = Between::spans(shards.0, shards.1).into_iter();
        let entries = held.filter_map(|span| {
            let value = kv.get(span.start()).unwrap()?.to_vec();
            Some((span.start().to_vec(), value))
        });
        Between::new(&entries.collect(), shards.0, shards.1).unwrap()
    };
    let between = read((GIVER, TAKER)).unwrap();
    assert_eq!(
        between.convey(span(), UNTIL),
        Some(conveyance(&meta, UNTIL)),
        "as the registry holds both"
    );
    let past = Span::new(at(9), End::Before(at(10))).unwrap();
    assert_eq!(between.convey(past, UNTIL), None, "not the giver's");
    assert_eq!(read((GIVER, ShardId::new(99))), None, "no such shard");
}

#[test]
fn an_open_conveyance_holds_both_shards_as_they_are() {
    let mut meta = two_shards();
    let first = conveyance(&meta, UNTIL);
    let later = conveyance(&meta, Deadline::from_millis(2_000));
    record(&mut meta, &conveying(first, &QUORUM, &QUORUM));
    assert_eq!(
        meta.make(&conveying(later, &QUORUM, &QUORUM)),
        refused(&Refusal::Conveying(GIVER)),
        "another"
    );
    for (shard, at) in [(GIVER, "a"), (TAKER, "zz")] {
        let domain = domain_of(shard.get(), &MEMBERS);
        assert_eq!(
            meta.make(&splitting(shard.get(), 1, at, domain, &QUORUM)),
            refused(&Refusal::Conveying(shard)),
            "a split of {shard}"
        );
    }
}

#[test]
fn a_conveyance_needs_both_committees_and_both_spans_as_they_are() {
    let mut meta = two_shards();
    let conveyance = conveyance(&meta, UNTIL);
    let short = refused(&Refusal::Unendorsed {
        side: Side::Committee,
        rejection: Rejection::Short { have: 2, need: 3 },
    });
    for (givers, takers) in [(&[11, 12][..], &QUORUM[..]), (&QUORUM, &[11, 12])] {
        let mutation = conveying(conveyance.clone(), givers, takers);
        assert_eq!(meta.make(&mutation), short, "{givers:?} and {takers:?}");
    }
    // Signed by both, each in the other's domain.
    let [by_taker, by_giver] =
        [7, 10].map(|id| signed(&QUORUM, &conveyance.statement(domain_of(id, &MEMBERS))));
    let swapped = ConveyanceCertificate::new(conveyance.clone(), by_giver, by_taker);
    assert_eq!(
        meta.make(&Mutation::Convey(swapped)),
        refused(&Refusal::Unendorsed {
            side: Side::Committee,
            rejection: Rejection::Forged(NodeId::new(11)),
        })
    );
    // Consented to before the giver split.
    let split = splitting(7, 1, "a", domain_of(7, &MEMBERS), &QUORUM);
    record(&mut meta, &split);
    assert_eq!(
        meta.make(&conveying(conveyance, &QUORUM, &QUORUM)),
        refused(&Refusal::Astray(GIVER))
    );
}

#[test]
fn a_conveyance_not_made_in_time_is_dropped_and_not_opened_again() {
    let mut meta = two_shards();
    let first = conveyance(&meta, UNTIL);
    let opening = conveying(first.clone(), &QUORUM, &QUORUM);
    record(&mut meta, &opening);
    let before = (kept(&meta, GIVER), kept(&meta, TAKER));
    let (mut giver, mut taker) = (Party::new(&meta, GIVER), Party::new(&meta, TAKER));

    let of_taker = settling(taker.proof(&first));
    assert_eq!(
        meta.make(&of_taker),
        refused(&Refusal::Settled(TAKER)),
        "the taker's proof settles nothing"
    );
    let unsigned = settling(giver.proof_by(&first, &[11, 12]));
    assert!(
        matches!(meta.make(&unsigned), Settled::Disallowed(_)),
        "too few signers"
    );

    // Prepared past its moment, the giver may still give it.
    prepare(&first, &mut giver, &mut taker);
    let past = |party: &mut Party| {
        party.now = Time::new(1_001_000_000);
        let ticked = party.apply(Command::Tick, None);
        assert!(matches!(ticked, Outcome::Committed(_)), "{ticked:?}");
    };
    past(&mut giver);
    let prepared = settling(giver.proof(&first));
    assert_eq!(meta.make(&prepared), refused(&Refusal::Undecided(GIVER)));

    // One that never prepared does not.
    let mut idle = Party::new(&meta, GIVER);
    past(&mut idle);
    record(&mut meta, &settling(idle.proof(&first)));
    assert_eq!((open(&meta, GIVER), open(&meta, TAKER)), (None, None));
    assert_eq!((kept(&meta, GIVER), kept(&meta, TAKER)), before);
    assert_eq!(
        meta.make(&opening),
        refused(&Refusal::Outdated { held: 1_000 }),
        "the same consents"
    );
    // The moment the giver's last was held until binds the giver alone.
    let other = Span::new(at(9), End::Before(at(10))).unwrap();
    let back = Conveyance::new(other, &before.1, &before.0, Deadline::from_millis(1)).unwrap();
    assert_eq!(Registry::opens(meta.ledger.kv(), &back), Ok(()));
    let again = conveyance(&meta, Deadline::from_millis(1_001));
    record(&mut meta, &conveying(again, &QUORUM, &QUORUM));
}
