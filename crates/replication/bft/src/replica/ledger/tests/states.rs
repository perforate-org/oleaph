//! The ledger with the states it keeps and takes.

/// A ledger that takes the state another kept.
mod taken {
    use std::num::NonZeroU64;

    use oleaph_allowance::Allowance;
    use oleaph_codec::Reader;
    use oleaph_graph::Partitions;
    use oleaph_shard::ShardState;
    use oleaph_storage::{Command, Fielded, Gathers as _, Mend, WriteBatch};

    use crate::checkpoint::{Height, Interval, Milestone};
    use crate::fixture::Tick;
    use crate::fixture::{ingress, order, vouchers};
    use crate::replica::ledger::tests::add_vertex;
    use crate::replica::states::{decode, start};
    use crate::replica::{Haul, Load, Owns as _, Spool};
    use crate::replica::{KeysIn, Ledger, Outline, Slack};

    /// The command that writes `key`, as a block orders it.
    fn write(key: &str) -> Vec<u8> {
        let command = Command::Kv(WriteBatch::new().put(key, "1")).encode();
        let command = command.unwrap().payload().to_vec();
        order(&ingress(1, 0, command))
    }

    /// A ledger that keeps its state every other height, `heights`
    /// applied, with the state it kept at each checkpoint.
    fn applied(heights: u8) -> (Ledger, Vec<(Milestone, Haul)>) {
        applied_from(heights, b"start")
    }

    /// As [`applied`], the consensus starting again at `start`.
    fn applied_from(heights: u8, start: &[u8]) -> (Ledger, Vec<(Milestone, Haul)>) {
        let every = Interval::new(NonZeroU64::new(2).unwrap());
        let mut ledger = Ledger::new(ShardState::default()).every(every);
        let mut kept = Vec::new();
        for height in 1..=heights {
            let commands = vec![write(&height.to_string())];
            let block = Tick::untimed(commands);
            let _settled = ledger.apply(&block, &vouchers());
            if !ledger.falls() {
                continue;
            }
            let snapshot = ledger
                .checkpoint_from(&crate::Annals::default(), start)
                .unwrap();
            kept.push((snapshot.milestone(), ledger.encoded_from(start)));
        }
        (ledger, kept)
    }

    #[test]
    fn a_ledger_moves_on_to_the_state_another_kept() {
        let (whole, kept) = applied(5);
        let (fourth, encoded) = kept[1].clone();
        assert_eq!(fourth.height(), Height::new(4));
        let (mut behind, _) = applied(1);
        let before = behind.attested();
        // Not one that is not the state named, nor one that reads as none.
        assert!(behind.leap(kept[0].0, &encoded).is_err(), "another state");
        let garbage = Haul::new(
            (b"garbage".to_vec(), Vec::new()),
            encoded.keys(),
            Vec::new(),
        );
        assert!(behind.leap(fourth, &garbage).is_err(), "none");
        let lacking = encoded.with(Vec::new());
        assert!(behind.leap(fourth, &lacking).is_err(), "without its keys");
        assert_eq!(behind.attested(), before, "as it was");
        let snapshot = behind.leap(fourth, &encoded).unwrap();
        assert_eq!(snapshot.milestone(), fourth);
        assert_eq!(behind.height(), Height::new(4));
        // It goes on as the one that applied every height.
        let fifth = Tick::untimed(vec![write("5")]);
        let _settled = behind.apply(&fifth, &vouchers());
        assert_eq!(behind.attested(), whole.attested());
        assert_eq!(behind.outline(), whole.outline());
        // A state no further than its own it does not move to.
        let (mut ahead, _) = applied(4);
        assert!(ahead.leap(fourth, &encoded).is_err(), "no further");
        let (mut further, _) = applied(5);
        assert!(further.leap(fourth, &encoded).is_err(), "behind it");
    }

    #[test]
    fn a_ledger_moves_on_to_the_graph_another_kept() {
        let vertices = |ledger: &mut Ledger, vgps: &[u32]| {
            for vgp in vgps {
                let vertex = Tick::untimed(vec![add_vertex(*vgp, 0)]);
                let _settled = ledger.apply(&vertex, &vouchers());
            }
        };
        let new = || Ledger::new(ShardState::default());
        let (mut whole, mut behind, mut none) = (new(), new(), new());
        vertices(&mut whole, &[3, 3, 5, 9]);
        vertices(&mut behind, &[3, 5]);
        let haul = whole.encoded();
        let state = Milestone::new(whole.height(), haul.manifest().unwrap().root());
        for ledger in [&mut behind, &mut none] {
            let snapshot = ledger.leap(state, &haul).unwrap();
            assert_eq!(snapshot.milestone(), state);
            assert_eq!(ledger.attested(), whole.attested());
            assert_eq!(ledger.attested(), ledger.afresh());
            assert_eq!(ledger.state().graph(), whole.state().graph());
        }
        let kept = whole.checkpoint_from(&crate::Annals::default(), &[]);
        assert_eq!(kept.unwrap().milestone(), state);
        vertices(&mut whole, &[5, 12]);
        vertices(&mut behind, &[5, 12]);
        assert_eq!(behind.attested(), whole.attested(), "it goes on");
    }

    /// The subtrees of the keys of `whole` that are cut as far as they go,
    /// as `behind` takes them: those it holds stay. And how many leaves it
    /// takes.
    fn differing(whole: &Ledger, behind: &Ledger) -> (Haul, usize) {
        let all = whole.encoded();
        let Some(Ok(Mend::Are(leaves))) = all.parts().next() else {
            panic!("it holds keys");
        };
        let mut taken = 0_usize;
        let (twigs, _) = whole.tree.keys(|_, _| true);
        let parts = twigs.iter().map(|twig| {
            let (first, last) = (twig.first().to_vec(), twig.last().to_vec());
            if behind.holds(twig) {
                return Load::Own(twig.clone());
            }
            let within = leaves
                .iter()
                .filter(|(key, _)| (&first..=&last).contains(&key));
            let within: Vec<_> = within.cloned().collect();
            taken = taken.saturating_add(within.len());
            Load::taken(within, &mut Spool::default()).unwrap()
        });
        let parts = parts.collect();
        (all.with(parts), taken)
    }

    #[test]
    fn a_ledger_moves_on_by_what_differs() {
        let dir = tempfile::tempdir().unwrap();
        let keys = |keys: std::ops::Range<u32>, value: &str| {
            let batch = keys.fold(WriteBatch::new(), |batch, key| {
                batch.put(key.to_be_bytes(), value)
            });
            let command = Command::Kv(batch).encode();
            let nonce = value.bytes().next().unwrap();
            order(&ingress(1, nonce, command.unwrap().payload().to_vec()))
        };
        let base = || {
            let mut ledger = Ledger::new(ShardState::default());
            let first = Tick::untimed(vec![keys(0..1000, "a")]);
            let _settled = ledger.apply(&first, &vouchers());
            ledger
        };
        let mut whole = base();
        let mut behind = base().housed(dir.path()).unwrap();
        for block in [vec![keys(300..303, "b")], vec![keys(1000..1001, "c")]] {
            let _settled = whole.apply(&Tick::untimed(block), &vouchers());
        }
        // What it applied itself, others did not, and nothing named it yet.
        let own = [keys(700..701, "d"), keys(2000..2001, "e")];
        let own = own.iter().map(Vec::as_slice);
        let _settled = behind.pass(crate::Time::ZERO, own, &vouchers()).unwrap();
        let mut told = behind.clone();
        told.name().unwrap();
        let (haul, taken) = differing(&whole, &told);
        assert!(taken < 50, "few of them: {taken}");
        let state = Milestone::new(whole.height(), haul.manifest().unwrap().root());
        for mut moved in [told, behind] {
            let snapshot = moved.leap(state, &haul).unwrap();
            assert_eq!(snapshot.milestone(), state);
            assert_eq!(moved.attested(), moved.afresh(), "the tree");
            assert_eq!(moved.state().kv(), whole.state().kv(), "the keys");
            let same = whole.encoded();
            assert_eq!(moved.encoded().framed(), same.framed());
            assert_eq!(moved.encoded().keys(), same.keys());
        }
    }

    #[test]
    fn a_state_larger_than_a_ledger_may_hold_is_in_files_as_it_moves_on() {
        type Place = fn(Ledger) -> Ledger;
        // Keys of 512 KiB each, 20 MiB of them.
        let write = |ledger: &mut Ledger, keys: std::ops::Range<u8>, value: u8| {
            for key in keys {
                let batch = WriteBatch::new().put([key], vec![value; 512 << 10]);
                let command = Command::Kv(batch).encode().unwrap();
                let order = order(&ingress(1, key, command.payload().to_vec()));
                let _settled = ledger.apply(&Tick::untimed(vec![order]), &vouchers());
            }
        };
        let mut whole = Ledger::new(ShardState::default());
        write(&mut whole, 0..41, 1);
        let places: [(Place, _); 3] = [
            (|ledger| ledger, false),
            (
                |ledger| ledger.within(Allowance::new(1 << 20).share()),
                true,
            ),
            (
                |ledger| ledger.keeping_in(KeysIn::Files(Slack::DEFAULT)),
                true,
            ),
        ];
        for (place, in_files) in places {
            let dir = tempfile::tempdir().unwrap();
            let behind = Ledger::new(ShardState::default()).housed(dir.path());
            let mut behind = place(behind.unwrap());
            write(&mut behind, 0..1, 2);
            let (haul, _) = differing(&whole, &behind);
            let state = Milestone::new(whole.height(), haul.manifest().unwrap().root());
            let before = (behind.attested(), behind.state().kv().clone());
            let mut loads = haul.loads();
            let _last = loads.pop();
            let lacking = haul.with(loads);
            assert!(behind.leap(state, &lacking).is_err(), "without a key");
            assert_eq!((behind.attested(), behind.state().kv().clone()), before);
            let _kept = behind.leap(state, &haul).unwrap();
            assert_eq!(behind.attested(), behind.afresh(), "the tree");
            assert_eq!(behind.state().kv(), whole.state().kv(), "the keys");
            assert_eq!(behind.state().waiting() < 41, in_files);
            // It goes on from there.
            write(&mut behind, 3..4, 4);
            assert_eq!(behind.attested(), behind.afresh(), "and after");
        }
    }

    #[test]
    fn an_outline_shows_the_state_kept_last_under_the_attested_root() {
        let (ledger, kept) = applied(5);
        let outline = ledger.outline();
        let summary = outline.state(ledger.attested()).unwrap();
        assert_eq!(summary.kept(), kept[1].0);
        let (other, _) = applied(3);
        assert!(outline.state(other.attested()).is_err(), "another root");
        let mut bytes = Vec::new();
        outline.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Outline::decode(&mut reader), Ok(outline));
        assert_eq!(reader.remaining(), 0);
        let short = &bytes[..bytes.len() - 1];
        assert!(Outline::decode(&mut Reader::new(short)).is_err());
    }

    #[test]
    fn a_state_holds_where_the_consensus_starts_again_under_its_root() {
        let (_, here) = applied_from(2, b"here");
        let (_, there) = applied_from(2, b"there");
        let (state, encoded) = &here[0];
        assert_eq!(start(encoded.framed()).unwrap(), b"here");
        assert!(
            decode(encoded.framed(), Fielded::default(), Partitions::default()).is_ok(),
            "the state reads back"
        );
        assert_ne!(*state, there[0].0, "the root covers it");
        let (ledger, _) = applied(1);
        assert!(!ledger.falls(), "no checkpoint at one");
    }
}

/// Two shards that hand a span of keys over, as the registry they follow
/// records.
mod handed {
    use std::collections::BTreeSet;

    use oleaph_graph::Vgp;
    use oleaph_shard::{Applied, Epoch, Manifest, Missing, Shard, ShardId, ShardState};
    use oleaph_storage::group;
    use oleaph_storage::{
        Command, Contents, Deadline, Decide, Decision, Draft, End, Hand, Handing, KvState, Moments,
        Outcome, Outline, Part, Passage, Piece, Prepare, Primary, SpaceId, Span, TxnId, Version,
        Way, WriteBatch,
    };

    use crate::committee::{Domain, Vouchers};
    use crate::fixture::{Tick, caller, certificate, committee, ingress, kept, vouchers};
    use crate::order::Conveyance;
    use crate::order::{Order, SignedIngress};
    use crate::replica::certified::Claim;
    use crate::replica::terms::Feeds;
    use crate::replica::terms::{Granted, Peers, Setting, Terms};
    use crate::replica::{Certified, Disallowed, Grounds, Ledger, Settled, Ungrounded};
    use crate::view::Time;

    const SPACE: SpaceId = SpaceId::DEFAULT;
    /// The last moment a part of the handover is prepared at.
    const UNTIL: Deadline = Deadline::from_millis(1_000);

    /// One beside partition `vgp` of the graph.
    fn key(vgp: u32, rest: &str) -> Vec<u8> {
        [&group::beside(Vgp::new(vgp))[..], rest.as_bytes()].concat()
    }

    /// The partitions 2 and 3.
    fn span() -> Span {
        Span::new(key(2, ""), End::Before(key(4, ""))).unwrap()
    }

    /// Shard 1 holds the partitions 0 to 7, shard 2 the rest.
    fn shard(id: u64) -> Shard {
        let keys = if id == 1 {
            Span::new("", End::Before(key(8, "")))
        } else {
            Span::new(key(8, ""), End::Unbounded)
        };
        Shard::new(SPACE, ShardId::new(id), keys.unwrap(), Epoch::ZERO)
    }

    fn conveyance() -> Conveyance {
        Conveyance::new(span(), &shard(1), &shard(2), UNTIL).unwrap()
    }

    fn domain(id: u64) -> Domain {
        Domain::new([u8::try_from(id).unwrap(); 32])
    }

    /// Terms that prove, and follow a registry that lists both shards and
    /// holds `conveyance` open.
    fn terms(conveyance: Option<Conveyance>) -> Terms {
        let peers = [1, 2].into_iter().fold(Peers::none(), |peers, id| {
            let shard = ShardId::new(id);
            let peers = peers.with(
                shard,
                Vouchers::new(crate::view::Epoch::FIRST, committee(), domain(id)),
            );
            peers.keeping(shard, SPACE)
        });
        let mut terms = Terms::first()
            .with(Setting::Prove)
            .with(Setting::Follow(ShardId::new(9)));
        let granted = Granted::new(BTreeSet::new(), Feeds::none());
        let granted = match conveyance {
            Some(conveyance) => granted.conveying(conveyance),
            None => granted,
        };
        terms.follow(1, peers, granted);
        terms
    }

    fn primary() -> Primary {
        Primary::new(SPACE, key(1, "decided here"))
    }

    fn passage(id: TxnId) -> Passage {
        Passage::new(id, primary(), UNTIL, span())
    }

    /// One of the shards, and the nonce of its next command.
    struct Side {
        id: u64,
        ledger: Ledger,
        nonce: u8,
        now: Time,
    }

    impl Side {
        fn new(id: u64, conveyance: Option<Conveyance>) -> Self {
            let state = ShardState::new(shard(id), KvState::default());
            Self {
                id,
                ledger: Ledger::new(state).on(terms(conveyance)),
                nonce: 0,
                now: Time::ZERO,
            }
        }

        /// What becomes of `command` on `grounds`, alone in the next block.
        /// The tree and the checkpoint the ledger keeps up are those of
        /// the state it holds.
        fn settle(&mut self, command: &Command, grounds: Option<&Certified>) -> Settled {
            self.nonce = self.nonce.checked_add(1).unwrap();
            let payload = command.clone().encode().unwrap().payload().to_vec();
            let expiry = self.now.get().checked_add(100).unwrap();
            let own = self.ledger.shard().clone();
            let signed =
                SignedIngress::sign(&caller(), &kept(&own), ingress(expiry, self.nonce, payload));
            let order = match grounds {
                None => Order::Command(signed),
                Some(proof) => {
                    let stood_on = Grounds::new(vec![proof.clone()]).unwrap();
                    stood_on.order(signed).unwrap()
                }
            };
            let block = Tick::at(self.now, vec![order.encode()]);
            let settled = self.ledger.apply(&block, &vouchers()).remove(0);
            assert_eq!(self.ledger.attested(), self.ledger.afresh(), "the tree");
            let annals = crate::Annals::default();
            let kept = self.ledger.checkpoint_from(&annals, &[]).unwrap();
            let whole = self.ledger.encoded().manifest().unwrap();
            assert_eq!(kept.milestone().root(), whole.root(), "the checkpoint");
            settled
        }

        fn apply(&mut self, command: &Command) -> Outcome {
            data(self.settle(command, None))
        }

        fn put(&mut self, key: Vec<u8>, value: &str) -> Settled {
            self.settle(&Command::Kv(WriteBatch::new().put(key, value)), None)
        }

        fn manifest(&self) -> Manifest {
            let state = self.ledger.state();
            let manifest = Manifest::of((state.kv(), state.graph()), &span());
            manifest.unwrap().unwrap().expect("in graphs of its own")
        }

        /// The proof of where the handover stands here, as the shard's
        /// committee certifies it.
        fn proof(&self) -> Certified {
            let proof = self.ledger.prove(&Claim::Txn(conveyance().id())).unwrap();
            let by = certificate(&self.ledger, &[1, 2, 3], domain(self.id), self.now);
            Certified::new(proof, by)
        }

        fn value(&self, key: &[u8]) -> Option<Vec<u8>> {
            let holds = self.ledger.shard().keys().contains(key);
            let value = self
                .ledger
                .kv()
                .get(key)
                .unwrap()
                .map(|value| value.to_vec());
            value.filter(|_| holds)
        }
    }

    fn data(settled: Settled) -> Outcome {
        let Settled::Applied(Applied::Data(outcome)) = settled else {
            panic!("{settled:?}");
        };
        outcome
    }

    fn part(way: Way, contents: Contents) -> Part {
        let nothing = Draft::new(Version::ZERO).into_part(SPACE);
        nothing.handing(Handing::new(way, span(), contents))
    }

    /// The part of the handover `id` that goes `way`, until `deadline`.
    fn prepare(id: TxnId, way: Way, contents: Contents, deadline: Deadline) -> Command {
        let parts = [Way::Give, Way::Take].map(|each| part(each, contents).digest().unwrap());
        let outline = Outline::of(parts).unwrap();
        let part = part(way, contents);
        Command::Prepare(Prepare::new(id, primary(), deadline, outline, part))
    }

    fn decide(decision: Decision) -> Command {
        let id = conveyance().id();
        Command::Decide(Decide::new(id, primary(), UNTIL, decision))
    }

    /// Sends `taker` what it misses of the span.
    fn stage(giver: &Side, taker: &mut Side) -> Contents {
        let whole = giver.manifest();
        for missing in whole.missing(&taker.manifest()) {
            let state = giver.ledger.state();
            let piece = match missing {
                Missing::Whole(piece) => piece,
                Missing::Cut(cutting) => {
                    cutting.read((state.kv(), state.graph())).unwrap().unwrap()
                }
            };
            let staged = taker.apply(&Command::Hand(Hand::Stage(conveyance().id(), piece)));
            assert!(matches!(staged, Outcome::Committed(_)), "{staged:?}");
        }
        whole.contents()
    }

    /// Both shards with their parts prepared, and values in the span.
    fn ready() -> (Side, Side) {
        let (mut giver, mut taker) = [1, 2].map(|id| Side::new(id, Some(conveyance()))).into();
        for (vgp, value) in [(1, "stays"), (2, "goes"), (3, "too")] {
            let put = data(giver.put(key(vgp, "k"), value));
            assert!(matches!(put, Outcome::Committed(_)), "{put:?}");
        }
        let vertex = Command::Graph(oleaph_graph::Change::AddNode {
            vgp: Vgp::new(2),
            labels: Vec::new(),
        });
        let added = giver.apply(&vertex);
        assert!(matches!(added, Outcome::Graphed { .. }), "{added:?}");
        let id = conveyance().id();
        let apart = giver.apply(&Command::Hand(Hand::Apart(passage(id))));
        assert!(matches!(apart, Outcome::Committed(_)), "{apart:?}");
        let opened = taker.apply(&Command::Hand(Hand::Open(passage(id))));
        assert!(matches!(opened, Outcome::Committed(_)), "{opened:?}");
        let held = giver.apply(&Command::Hand(Hand::Still(passage(id))));
        assert!(matches!(held, Outcome::Committed(_)), "{held:?}");
        let contents = stage(&giver, &mut taker);
        for (side, way) in [(&mut giver, Way::Give), (&mut taker, Way::Take)] {
            let outcome = side.apply(&prepare(id, way, contents, UNTIL));
            assert!(matches!(outcome, Outcome::Prepared { .. }), "{outcome:?}");
        }
        (giver, taker)
    }

    #[test]
    fn a_span_changes_hands_on_each_shards_proof_of_the_other() {
        let (mut giver, mut taker) = ready();
        let commit = decide(Decision::Commit(Moments::since(Deadline::from_millis(1))));
        let early = giver.settle(&commit, None);
        assert!(
            matches!(early, Settled::Ungrounded(Ungrounded::Unprepared(_))),
            "{early:?}"
        );
        let decided = data(giver.settle(&commit, Some(&taker.proof())));
        let Outcome::Decided(at) = decided else {
            panic!("{decided:?}");
        };
        assert_eq!(giver.value(&key(2, "k")), None, "given away");
        assert_eq!(giver.value(&key(1, "k")).unwrap(), b"stays");
        let vgp = Vgp::new(2);
        assert_eq!(giver.ledger.state().graph().held().count(), 0);
        let told = decide(Decision::Committed(at.moment()));
        let alone = taker.settle(&told, None);
        assert_eq!(alone, Settled::Ungrounded(Ungrounded::Undecided));
        let took = data(taker.settle(&told, Some(&giver.proof())));
        assert!(matches!(took, Outcome::Decided(_)), "{took:?}");
        assert_eq!(taker.value(&key(2, "k")).unwrap(), b"goes");
        assert_eq!(taker.value(&key(3, "k")).unwrap(), b"too");
        assert!(taker.ledger.state().graph().tract(vgp).is_some());

        // Each is what the registry will say of it.
        let after = conveyance().handover(&shard(1), &shard(2)).unwrap();
        assert_eq!(giver.ledger.shard(), after.from());
        assert_eq!(taker.ledger.shard(), after.to());
        assert!(conveyance().is_given_by(giver.ledger.shard()));
        assert!(!conveyance().is_given_by(&shard(1)), "not before");
        assert!(!conveyance().is_given_by(taker.ledger.shard()), "nor by it");

        // Nor does it hand the span to a shard it does not name.
        assert_eq!(conveyance().handover(&shard(1), &shard(3)), None);

        // What is left goes, and the conveyance lets nothing more go.
        while giver.ledger.kv().moving().is_littered() {
            let swept = giver.apply(&Command::Hand(Hand::Sweep));
            assert!(matches!(swept, Outcome::Committed(_)), "{swept:?}");
        }
        let written = taker.put(key(2, "k"), "anew");
        assert!(matches!(data(written), Outcome::Committed(_)));
        let again = Command::Hand(Hand::Still(passage(conveyance().id())));
        assert_eq!(giver.settle(&again, None), unrecorded());
    }

    fn unrecorded() -> Settled {
        let why = "the registry the shard follows records no such handover";
        Settled::Disallowed(Disallowed::new(why))
    }

    #[test]
    fn a_conveyance_shows_who_hands_what_to_whom() {
        let shown = conveyance().to_string();
        let parties = " from s1 at e0 to s2 at e0 until 1000000000ns";
        assert_eq!(shown, format!("{}{parties}", span()));
    }

    #[test]
    fn only_the_conveyance_the_registry_records_moves_keys() {
        let id = conveyance().id();
        let contents = Contents::new([0; 32]);
        let late = Deadline::from_millis(1_001);
        let narrow = Span::new(key(2, ""), End::Before(key(3, ""))).unwrap();
        let still = |passage| Command::Hand(Hand::Still(passage));
        let apart = |passage| Command::Hand(Hand::Apart(passage));
        let open = |passage| Command::Hand(Hand::Open(passage));
        let stage = |by| Command::Hand(Hand::Stage(by, Piece::Pages(Vec::new())));
        let refused = [
            still(passage(TxnId::new(1))),
            still(Passage::new(id, primary(), late, span())),
            still(Passage::new(id, primary(), UNTIL, narrow.clone())),
            apart(passage(TxnId::new(1))),
            open(passage(id)),
            stage(id),
            prepare(id, Way::Take, contents, UNTIL),
            prepare(id, Way::Give, contents, late),
            prepare(TxnId::new(1), Way::Give, contents, UNTIL),
        ];
        let mut giver = Side::new(1, Some(conveyance()));
        for command in &refused {
            assert_eq!(giver.settle(command, None), unrecorded(), "{command:?}");
        }
        let mut taker = Side::new(2, Some(conveyance()));
        for command in [
            open(Passage::new(id, primary(), UNTIL, narrow)),
            open(passage(TxnId::new(1))),
            stage(TxnId::new(1)),
            still(passage(id)),
            apart(passage(id)),
        ] {
            assert_eq!(taker.settle(&command, None), unrecorded(), "{command:?}");
        }

        // None is recorded, or its moment passed.
        let mut bare = Side::new(1, None);
        assert_eq!(bare.settle(&still(passage(id)), None), unrecorded());
        giver.now = Time::at(UNTIL);
        let held = data(giver.settle(&still(passage(id)), None));
        assert!(matches!(held, Outcome::Committed(_)), "in time: {held:?}");
        giver.now = Time::at(UNTIL.next());
        assert_eq!(giver.settle(&still(passage(id)), None), unrecorded());
    }
}
