//! Calls of an app that reach the graph of two shards: run apart from them,
//! and prepared by each from what the call read.

use std::sync::atomic::{AtomicU32, Ordering};

use lara_graph::{Direction, NodeLabel};
use oleaph_graph::{
    Answer, AnyProperty, Applied as GraphApplied, Change, EdgeIntents, Ends, Finding, Found,
    GlobalVertexId, GraphRead, Labeled, Neighbors, PropertyValue, Roster, Vgp,
};
use oleaph_shard::{Applied, Reading, ShardId, Split};
use oleaph_storage::group::{Slot, Slots, holds_partition, reserved, roster};
use oleaph_storage::{
    Abort, Access, Ahead, AppName, Call, Calling, Claim, Command, Deadline, Decide, Decision,
    Delivery, Digest, Graphing as _, Interpreted, Kept, Memory, MessageId, Missing, Outcall,
    Outcalled, Outcome, Primary, Recipient, Scout, Sure as _, TxnId, Unread, Version, WriteBatch,
    run_apart,
};

use super::{FOLLOWS, SPACE, Side, done, found, install, leaving, procedure};

const EXPIRES: Deadline = Deadline::from_millis(1_000_000);

/// Two shards with an app, and vertices: two on the first shard, then two on
/// the second.
struct Two {
    sides: [Side; 2],
    vertices: [GlobalVertexId; 4],
}

/// A call that ran apart from the shards.
struct Apart {
    /// What it replied and did in the graph, or why it was stopped.
    ran: Result<(Interpreted, EdgeIntents), Abort>,
    /// All it read.
    read: Scout,
}

fn app() -> AppName {
    "notes".parse().unwrap()
}

/// A call of the app that does `does`.
fn calling(
    does: impl Fn(&mut Calling<'_, '_>) -> Result<Interpreted, Unread> + Send + Sync + 'static,
) -> Call {
    Call::app(app(), procedure(does), Vec::new(), Vec::new())
}

/// A call that reads what each of `vertices` leads to.
fn looking(vertices: [GlobalVertexId; 2]) -> Call {
    calling(move |session| {
        for vertex in vertices {
            let _found = session.read_graph(&leaving(vertex))?;
        }
        Ok(done())
    })
}

fn change(session: &mut Calling<'_, '_>, change: Change) -> Result<Answer, Unread> {
    session.change_graph(change)
}

/// What leads to `vertex`.
const fn entering(vertex: GlobalVertexId) -> GraphRead {
    GraphRead::Neighbors(Neighbors::new(vertex, FOLLOWS, Direction::Incoming))
}

impl Two {
    /// With an edge from the second vertex to the third, the app granted
    /// `grants`.
    fn new(grants: &str) -> Self {
        Self::split_at(Slot::new(8192).unwrap().start(), grants)
    }

    /// The same, the second shard from `at` on.
    fn split_at(at: impl Into<Vec<u8>>, grants: &str) -> Self {
        let mut left = Side::new();
        let vertices = [1, 2, 9000, 9001].map(|vgp| left.vertex(vgp));
        let [_, b, c, _] = vertices;
        let linked = left.apply(Command::Graph(Change::AddEdge(Ends::new(b, FOLLOWS, c))));
        assert!(matches!(linked, Outcome::Graphed { .. }), "{linked:?}");
        let split = Split::new(at.into(), ShardId::new(2), left.state.shard().epoch());
        let halves = left.state.split(&split, Memory::default());
        let (_halves, state) = halves.sure().unwrap();
        let right = Side {
            state,
            applied: left.applied,
            clock: left.clock,
        };
        let mut sides = [left, right];
        for side in &mut sides {
            install(side, &app(), grants);
        }
        Self { sides, vertices }
    }

    /// Runs `call` apart from the shards, reading of them what it lacks:
    /// what it replied, what it did in the graph and all it read.
    fn run(&self, call: &Call) -> Apart {
        let digest = Digest::component(b"doing");
        let kv = self.sides[0].state.kv();
        let kept = Kept::installed(kv.procedure(digest), kv.allowance(), digest);
        let kept = kept.reaching(Some(Access::Write));
        let mut scout = Scout::default();
        for _ in 0..64 {
            let nowhere = &mut |_read: &GraphRead| Err(Abort::Ungraphed);
            let ran = match run_apart(call, Deadline::ZERO, (&mut scout, nowhere), &kept) {
                Ok(ran) => ran,
                Err(missing) => {
                    self.tell(missing, &mut scout);
                    continue;
                }
            };
            let ran = ran.and_then(|(ran, drawn)| {
                let (reply, _writes, _asked, stopped) = ran.into_parts();
                stopped.map_or(Ok((reply, drawn)), Err)
            });
            return Apart { ran, read: scout };
        }
        panic!("a run reads what the one before read");
    }

    /// Has `read` told what it lacks.
    fn tell(&self, missing: Missing, read: &mut Scout) {
        match missing {
            Missing::Graph(reads) => {
                let found = reads.iter().map(|asked| (*asked, self.finds(asked)));
                found.for_each(|(asked, finding)| read.looked(asked, finding));
            }
            Missing::Keys(keys) => {
                let values = keys.iter().map(|key| self.value(key)).collect::<Vec<_>>();
                let found = keys.into_iter().zip(values);
                found.for_each(|(key, value)| read.read(key, value));
            }
            Missing::Listed(roster) => self.list(roster, read),
            missing @ Missing::Windows(_) => panic!("{missing:?}: no call here scans keys"),
        }
    }

    /// What `key` holds on its shard.
    fn value(&self, key: &[u8]) -> Option<Vec<u8>> {
        let mut sides = self.sides.iter();
        let holder = sides.find(|side| side.state.shard().keys().contains(key));
        let read = holder.map(|side| side.state.kv().get(key).ok().flatten());
        read.flatten().map(Into::into)
    }

    /// Has the moment of the last command pass on each shard.
    fn pass(&mut self) {
        for side in &mut self.sides {
            let passed = side.apply(Command::Kv(WriteBatch::new()));
            assert!(matches!(passed, Outcome::Committed(_)), "{passed:?}");
        }
    }

    /// Has `read` told what `roster` finds on each shard, whose last command
    /// was [`Two::pass`].
    fn list(&self, roster: Roster, read: &mut Scout) {
        for side in &self.sides {
            let spans = side.state.shard().keys().iter();
            let pages = spans.filter_map(|span| Slots::of(&span)).map(|slots| {
                let ends = [slots.first(), slots.last()].map(|slot| Vgp::new(slot.get()));
                roster.within(&(ends[0]..=ends[1]))
            });
            for page in pages.flatten() {
                // Before the last, for that moment is not over yet.
                let now = Deadline::from_millis(side.clock.checked_sub(1).unwrap());
                let reading = Reading::from(&side.state);
                let listed = reading.vertices_as_of(now, &page).unwrap();
                let whole = page.rest(&listed).is_none();
                let count = reading.count_as_of(now, &page).unwrap();
                let listing = u64::try_from(listed.len()).unwrap();
                assert!(
                    count == listing || !whole && count > listing,
                    "{count} counted and {listing} listed"
                );
                read.listed(page, listed);
            }
        }
    }

    fn holder(&self, vgp: Vgp) -> &Side {
        let holds = |side: &&Side| holds_partition(side.state.shard().keys(), vgp);
        self.sides.iter().find(holds).unwrap()
    }

    /// The claim that `call` read `read` on the two shards.
    fn claim(&self, call: &Call, read: Scout) -> Claim {
        let shards = self.sides.each_ref().map(|side| {
            let keys = side.state.shard().keys().clone();
            (keys, side.state.kv().version())
        });
        let ran = (Digest::component(b"doing").into(), Deadline::ZERO);
        Claim::new((SPACE, call.clone()), ran, read, shards.to_vec()).unwrap()
    }

    /// How the shards take their parts of `claim`, of transaction `txn`.
    fn prepare(&mut self, txn: u128, claim: &Claim) -> [Outcome; 2] {
        let primary = Primary::new(SPACE, Vec::new());
        let mut place = 0_usize;
        self.sides.each_mut().map(|side| {
            let named = (TxnId::new(txn), primary.clone(), EXPIRES);
            let ahead = Ahead::new(named, claim.clone(), place).unwrap();
            place = place.checked_add(1).unwrap();
            side.apply(Command::Ahead(Box::new(ahead)))
        })
    }

    /// Commits transaction `txn` on both.
    fn commit(&mut self, txn: u128) {
        for side in &mut self.sides {
            let primary = Primary::new(SPACE, Vec::new());
            let commit = Decision::Commit(Deadline::from_millis(side.clock));
            let decide = Decide::new(TxnId::new(txn), primary, EXPIRES, commit);
            let decided = side.apply(Command::Decide(decide));
            assert!(matches!(decided, Outcome::Decided(_)), "{decided:?}");
        }
    }

    /// What `read` finds on the shard that holds its vertex.
    fn finds(&self, read: &GraphRead) -> Finding {
        self.holder(read.vgp()).state.graph().read(read)
    }
}

fn is_prepared(outcomes: &[Outcome; 2]) -> bool {
    outcomes
        .iter()
        .all(|outcome| matches!(outcome, Outcome::Prepared(_)))
}

/// The call that moves the edge from `b` to `c` over to `a`, once it found
/// it there, and sees the graph as it left it.
fn moving([a, b, c]: [GlobalVertexId; 3]) -> Call {
    calling(move |session| {
        assert_eq!(
            session.read_graph(&leaving(b))?,
            Ok(found(vec![c])),
            "there"
        );
        let unlinked = change(session, Change::RemoveEdge(Ends::new(b, FOLLOWS, c)))?;
        assert!(
            matches!(unlinked, Answer::Applied(GraphApplied::Unlinked(_))),
            "{unlinked:?}"
        );
        let linked = change(session, Change::AddEdge(Ends::new(a, FOLLOWS, c)))?;
        assert_eq!(linked, Answer::Applied(GraphApplied::Linked), "added");
        assert_eq!(
            session.read_graph(&leaving(b))?,
            Ok(found(Vec::new())),
            "gone"
        );
        assert_eq!(
            session.read_graph(&entering(c))?,
            Ok(found(vec![a])),
            "moved"
        );
        Ok(done())
    })
}

#[test]
fn a_call_changes_edges_across_shards() {
    let mut two = Two::new("write-graph");
    let [a, b, c, _] = two.vertices;
    let call = moving([a, b, c]);
    let Apart { ran, read } = two.run(&call);
    let (reply, drawn) = ran.unwrap();
    assert_eq!(reply, done());
    assert!(!drawn.is_read_only());
    let claim = two.claim(&call, read);
    let prepared = two.prepare(1, &claim);
    assert!(is_prepared(&prepared), "{prepared:?}");
    assert_eq!(two.finds(&leaving(b)), Ok(found(vec![c])), "not yet");
    two.commit(1);
    assert_eq!(two.finds(&leaving(b)), Ok(found(Vec::new())));
    assert_eq!(two.finds(&leaving(a)), Ok(found(vec![c])));
    assert_eq!(two.finds(&entering(c)), Ok(found(vec![a])));
}

/// A vertex goes with its edges, whatever shards they lead to.
#[test]
fn a_call_removes_a_vertex_across_shards() {
    let mut two = Two::new("write-graph");
    let [_, b, c, _] = two.vertices;
    let call = calling(move |session| {
        let removed = change(session, Change::RemoveNode(c))?;
        assert_eq!(removed, Answer::Applied(GraphApplied::Removed));
        assert_eq!(session.read_graph(&leaving(b))?, Ok(found(Vec::new())));
        Ok(done())
    });
    let read = two.run(&call).read;
    let claim = two.claim(&call, read);
    let prepared = two.prepare(1, &claim);
    assert!(is_prepared(&prepared), "{prepared:?}");
    two.commit(1);
    assert_eq!(two.finds(&leaving(b)), Ok(found(Vec::new())));
    assert!(two.finds(&leaving(c)).is_err(), "gone");
}

/// The shard whose graph is not as the call read it any more refuses its
/// part, and so does one that is told what was never there.
#[test]
fn a_shard_refuses_a_part_that_read_another_graph() {
    let redrawn = Outcome::Aborted(Abort::Redrawn);
    let mut two = Two::new("write-graph");
    let [a, b, c, d] = two.vertices;
    let call = looking([b, d]);
    let read = two.run(&call).read;
    let mut lying = read.clone();
    lying.looked(leaving(d), Ok(found(vec![c])));
    let lie = two.claim(&call, lying);
    let [left, right] = two.prepare(1, &lie);
    assert!(matches!(left, Outcome::Prepared(_)), "{left:?}");
    assert_eq!(right, redrawn, "a lie");
    let honest = two.claim(&call, read);
    let added = || Command::Graph(Change::AddEdge(Ends::new(b, FOLLOWS, a)));
    let linked = two.sides[0].apply(added());
    assert!(
        matches!(linked, Outcome::Aborted(Abort::Held { .. })),
        "what a part read stays as it is: {linked:?}"
    );
    let primary = Primary::new(SPACE, Vec::new());
    let undo = Decide::new(TxnId::new(1), primary, EXPIRES, Decision::Abort);
    let _undone = two.sides[0].apply(Command::Decide(undo));
    assert!(matches!(
        two.sides[0].apply(added()),
        Outcome::Graphed { .. }
    ));
    let [stale, fresh] = two.prepare(2, &honest);
    assert_eq!(stale, redrawn);
    assert!(matches!(fresh, Outcome::Prepared(_)), "{fresh:?}");
}

/// What a vertex has of its own stays while a part that read it is not
/// decided, and nothing else does.
#[test]
fn labels_a_part_read_wait_for_it() {
    let mut two = Two::new("read-graph");
    let [a, b, _, d] = two.vertices;
    let label = |vertex| Change::AddNodeLabel {
        vertex,
        label: NodeLabel::new(2),
    };
    let call = calling(move |session| {
        assert_eq!(
            session.read_graph(&GraphRead::Labels(a))?,
            Ok(Found::Labels(Vec::new()))
        );
        let _found = session.read_graph(&leaving(d))?;
        Ok(done())
    });
    let read = two.run(&call).read;
    let claim = two.claim(&call, read);
    let prepared = two.prepare(1, &claim);
    assert!(is_prepared(&prepared), "{prepared:?}");
    let left = &mut two.sides[0];
    let held = left.apply(Command::Graph(label(a)));
    assert!(
        matches!(held, Outcome::Aborted(Abort::Held { .. })),
        "{held:?}"
    );
    let other = left.apply(Command::Graph(label(b)));
    assert!(matches!(other, Outcome::Graphed { .. }), "{other:?}");
    let reads = Command::Call(super::call(move |session| {
        let _labels = session.read_graph(&GraphRead::Labels(a))?;
        Ok(done())
    }));
    assert_eq!(left.apply(reads), left.replied(), "others may read them");
    two.commit(1);
    let after = two.sides[0].apply(Command::Graph(label(a)));
    assert!(matches!(after, Outcome::Graphed { .. }), "{after:?}");
}

/// Each shard judges by the app's grants what the call did there.
#[test]
fn an_app_reaches_as_much_across_shards_as_it_is_granted() {
    let ungranted = Outcome::Aborted(Abort::Ungranted);
    for (grants, reads, changes) in [
        ("read:users/", false, false),
        ("read-graph", true, false),
        ("write-graph", true, true),
    ] {
        let mut two = Two::new(grants);
        let [a, b, c, _] = two.vertices;
        let reading = looking([b, c]);
        for (txn, call, may) in [(1, reading, reads), (2, moving([a, b, c]), changes)] {
            let read = two.run(&call).read;
            let claim = two.claim(&call, read);
            let prepared = two.prepare(txn, &claim);
            if may {
                assert!(is_prepared(&prepared), "{grants}: {prepared:?}");
                two.commit(txn);
            } else {
                assert_eq!(prepared, [&ungranted; 2].map(Clone::clone), "{grants}");
            }
        }
    }
}

/// The label and the property the calls here change.
const TAG: NodeLabel = NodeLabel::new(2);
const LEVEL: AnyProperty = AnyProperty::new(0);

fn level(level: u32) -> PropertyValue {
    PropertyValue::of(&level).unwrap()
}

/// Whether `vertex` has the label, and what it has under the property.
const fn owned(vertex: GlobalVertexId) -> [GraphRead; 2] {
    [
        GraphRead::Labels(vertex),
        GraphRead::Property(vertex, LEVEL),
    ]
}

/// What a vertex has of its own is changed with the rest, on the shard of
/// each, and stays till that is decided.
#[test]
fn a_call_labels_vertices_and_sets_their_values_across_shards() {
    let mut two = Two::new("write-graph");
    let [a, b, c, _] = two.vertices;
    let set = |vertex, value| Change::SetProperty {
        vertex,
        property: LEVEL,
        value: level(value),
    };
    let first = two.sides[1].apply(Command::Graph(set(c, 1)));
    assert!(matches!(first, Outcome::Graphed { .. }), "{first:?}");
    let call = calling(move |session| {
        for (vertex, was) in [(a, None), (c, Some(level(1)))] {
            let valued = change(session, set(vertex, 7))?;
            assert_eq!(valued, Answer::Applied(GraphApplied::Valued(was)));
            let labeled = change(session, Change::AddNodeLabel { vertex, label: TAG })?;
            assert_eq!(
                labeled,
                Answer::Applied(GraphApplied::Labeled(Labeled::New))
            );
            let [labels, value] = owned(vertex);
            let found = [session.read_graph(&labels)?, session.read_graph(&value)?];
            assert_eq!(found[0], Ok(Found::Labels(vec![TAG])), "its own change");
            assert_eq!(found[1], Ok(Found::Property(Some(level(7)))));
        }
        Ok(done())
    });
    let read = two.run(&call).read;
    let claim = two.claim(&call, read);
    let prepared = two.prepare(1, &claim);
    assert!(is_prepared(&prepared), "{prepared:?}");
    let before = two.sides[0].state.kv().version();
    let left = &mut two.sides[0];
    let held = left.apply(Command::Graph(set(a, 3)));
    assert!(
        matches!(held, Outcome::Aborted(Abort::Held { .. })),
        "{held:?}"
    );
    let other = left.apply(Command::Graph(set(b, 3)));
    assert!(matches!(other, Outcome::Graphed { .. }), "{other:?}");
    two.commit(1);
    for vertex in [a, c] {
        let [labels, value] = owned(vertex);
        assert_eq!(two.finds(&labels), Ok(Found::Labels(vec![TAG])));
        assert_eq!(two.finds(&value), Ok(Found::Property(Some(level(7)))));
    }
    let [labels, value] = owned(a);
    let mut then = Reading::from(&two.sides[0].state).look(before);
    assert_eq!(then.read(&labels), Ok(Ok(Found::Labels(Vec::new()))));
    assert_eq!(then.read(&value), Ok(Ok(Found::Property(None))));
}

/// A call that lists the labeled vertices, `before`, labels `vertex` and
/// lists them again.
fn tagging(before: Vec<GlobalVertexId>, vertex: GlobalVertexId) -> Call {
    calling(move |session| {
        let listed = session.list_graph(Some(TAG))?;
        assert_eq!(listed, Some(before.clone()), "before");
        let labeled = change(session, Change::AddNodeLabel { vertex, label: TAG })?;
        let new = Answer::Applied(GraphApplied::Labeled(Labeled::New));
        assert_eq!(labeled, new, "it was not");
        let mut after = before.clone();
        after.push(vertex);
        after.sort();
        assert_eq!(session.list_graph(Some(TAG))?, Some(after), "its own");
        Ok(done())
    })
}

/// The vertices of a label are found on all shards, and each sees to it that
/// its own are the same still.
#[test]
fn a_call_lists_the_vertices_of_all_shards() {
    let mut two = Two::new("write-graph");
    let [a, b, c, d] = two.vertices;
    let tag = |vertex| Command::Graph(Change::AddNodeLabel { vertex, label: TAG });
    let tagged = [(0, b), (1, c)].map(|(side, vertex)| two.sides[side].apply(tag(vertex)));
    for outcome in tagged {
        assert!(matches!(outcome, Outcome::Graphed { .. }), "{outcome:?}");
    }
    two.pass();
    let call = tagging(vec![b, c], a);
    let read = two.run(&call).read;
    let claim = two.claim(&call, read.clone());
    let prepared = two.prepare(1, &claim);
    assert!(is_prepared(&prepared), "{prepared:?}");
    let held = two.sides[1].apply(tag(d));
    assert!(
        matches!(held, Outcome::Aborted(Abort::Held { .. })),
        "{held:?}"
    );
    two.commit(1);
    let late = two.sides[1].apply(tag(d));
    assert!(matches!(late, Outcome::Graphed { .. }), "{late:?}");
    two.pass();
    let everything = calling(move |session| {
        assert_eq!(session.list_graph(None)?, Some(vec![a, b, c, d]));
        assert_eq!(session.list_graph(Some(TAG))?, Some(vec![a, b, c, d]));
        Ok(done())
    });
    assert_eq!(two.run(&everything).ran.unwrap().0, done());
    // As it was before the others were labeled.
    let stale = two.claim(&call, read);
    let refused = two.prepare(2, &stale);
    assert_eq!(refused, [(); 2].map(|()| Outcome::Aborted(Abort::Redrawn)));
}

/// No shard could tell whether vertices past its own are the same still.
#[test]
fn a_list_that_runs_on_past_a_shard_is_none_to_prepare() {
    let mut two = Two::new("read-graph");
    let all = two.vertices.to_vec();
    let call = calling(|session| {
        let _listed = session.list_graph(None)?;
        Ok(done())
    });
    two.pass();
    let cut = two.run(&call).read;
    let claim = two.claim(&call, cut);
    assert!(is_prepared(&two.prepare(1, &claim)));
    let mut whole = Scout::default();
    whole.listed(roster(None), all);
    let uncut = two.claim(&call, whole);
    let prepared = two.prepare(2, &uncut);
    let refused = prepared.iter().all(|of| matches!(of, Outcome::Aborted(_)));
    assert!(refused, "{prepared:?}");
}

/// What lies beside the vertices is read with their graph, and is the same
/// still when the shards prepare.
#[test]
fn a_call_reads_what_lies_beside_vertices_across_shards() {
    let mut two = Two::new("read-graph");
    let keys = [1, 2, 9000].map(|vgp| reserved(Slot::new(vgp).unwrap(), b"R"));
    let put = |key: &[u8], value: &str| Command::Kv(WriteBatch::new().put(key, value));
    for (side, key) in [(0, &keys[0]), (1, &keys[2])] {
        let written = two.sides[side].apply(put(key, "old"));
        assert!(matches!(written, Outcome::Committed(_)), "{written:?}");
    }
    let asked = keys.to_vec();
    let call = calling(move |session| {
        let old = || Some(b"old".to_vec());
        assert_eq!(session.read_beside(&asked)?, [old(), None, old()]);
        Ok(done())
    });
    let run = two.run(&call);
    assert_eq!(run.ran.unwrap().0, done());
    let claim = two.claim(&call, run.read);
    let prepared = two.prepare(1, &claim);
    assert!(is_prepared(&prepared), "{prepared:?}");
    let held = two.sides[0].apply(put(&keys[1], "new"));
    assert!(
        matches!(held, Outcome::Aborted(Abort::Locked { .. })),
        "{held:?}"
    );
    two.commit(1);
    let written = two.sides[0].apply(put(&keys[1], "new"));
    assert!(matches!(written, Outcome::Committed(_)), "{written:?}");
    let [stale, fresh] = two.prepare(2, &claim);
    assert!(matches!(stale, Outcome::Aborted(_)), "{stale:?}");
    assert!(matches!(fresh, Outcome::Prepared(_)), "{fresh:?}");
}

/// A call that adds a labeled vertex near `near`, which `from` leads to, and
/// replies it.
fn growing(near: GlobalVertexId, from: GlobalVertexId) -> Call {
    calling(move |session| {
        let place = session.place(&[near])?;
        let labels = vec![TAG];
        let answer = change(session, Change::PlaceNode { place, labels })?;
        let Answer::Applied(GraphApplied::Added(vertex)) = answer else {
            panic!("{answer:?}");
        };
        let linked = change(session, Change::AddEdge(Ends::new(from, FOLLOWS, vertex)))?;
        assert_eq!(linked, Answer::Applied(GraphApplied::Linked), "to it");
        let found = session.read_graph(&GraphRead::Labels(vertex))?;
        assert_eq!(found, Ok(Found::Labels(vec![TAG])), "there at once");
        Ok(Interpreted::Replied(vertex.to_bits().to_string().into()))
    })
}

/// The vertex a call replied.
fn grown(run: &Apart) -> GlobalVertexId {
    let Ok((Interpreted::Replied(bits), _)) = &run.ran else {
        panic!("{:?}", run.ran);
    };
    let bits = String::from_utf8(bits.clone()).unwrap();
    GlobalVertexId::from_bits(bits.parse().unwrap()).unwrap()
}

/// A vertex has the number its call told of, whatever is added while it is
/// not decided, and is none till it commits.
#[test]
fn a_call_adds_a_vertex_across_shards() {
    let mut two = Two::new("write-graph");
    let [a, _, c, d] = two.vertices;
    let call = growing(c, a);
    let run = two.run(&call);
    let added = grown(&run);
    let labels = GraphRead::Labels(added);
    assert_eq!(added.vgp(), c.vgp(), "beside its neighbor");
    let claim = two.claim(&call, run.read);
    let before = two.sides[1].state.kv().version();
    let prepared = two.prepare(1, &claim);
    assert!(is_prepared(&prepared), "{prepared:?}");
    assert!(two.finds(&labels).is_err(), "not yet");
    let right = &mut two.sides[1];
    let link = Change::AddEdge(Ends::new(d, FOLLOWS, added));
    let refused = right.apply(Command::Graph(link.clone()));
    assert!(!is_linked(&refused), "to no vertex: {refused:?}");
    let other = right.apply(Command::Graph(Change::AddNode {
        vgp: added.vgp(),
        labels: Vec::new(),
    }));
    let Outcome::Graphed {
        answer: Answer::Applied(GraphApplied::Added(other)),
        ..
    } = other
    else {
        panic!("{other:?}");
    };
    assert_ne!(other, added, "its number is taken");
    two.commit(1);
    assert_eq!(two.finds(&labels), Ok(Found::Labels(vec![TAG])));
    assert_eq!(two.finds(&leaving(a)), Ok(found(vec![added])));
    assert_eq!(two.finds(&entering(added)), Ok(found(vec![a])));
    let mut then = Reading::from(&two.sides[1].state).look(before);
    assert!(then.read(&labels).unwrap().is_err(), "added since");
    assert!(is_linked(&two.sides[1].apply(Command::Graph(link))));
}

fn is_linked(outcome: &Outcome) -> bool {
    let linked = Answer::Applied(GraphApplied::Linked);
    matches!(outcome, Outcome::Graphed { answer, .. } if *answer == linked)
}

/// One that aborts leaves no vertex, and its number to no other; one told
/// another number than it would get is not prepared.
#[test]
fn a_vertex_of_a_call_that_aborts_is_none() {
    let mut two = Two::new("write-graph");
    let [a, _, c, _] = two.vertices;
    let call = growing(c, a);
    let run = two.run(&call);
    let added = grown(&run);
    let claim = two.claim(&call, run.read);
    let prepared = two.prepare(1, &claim);
    assert!(is_prepared(&prepared), "{prepared:?}");
    let [kept, late] = two.prepare(2, &claim);
    assert!(matches!(kept, Outcome::Prepared(_)), "{kept:?}");
    assert_eq!(late, Outcome::Aborted(Abort::Redrawn));
    let nodes = |of: &Two| {
        let graph = of.sides[1].state.graph().graph(added.vgp());
        graph.map(|graph| (graph.node_count(), graph.live_node_count()))
    };
    let while_prepared = nodes(&two);
    let mut noted = Vec::new();
    for (txn, side) in [(1, 0), (2, 0), (1, 1)] {
        let primary = Primary::new(SPACE, Vec::new());
        let undo = Decide::new(TxnId::new(txn), primary, EXPIRES, Decision::Abort);
        noted = two.sides[side].apply_telling(Command::Decide(undo)).1;
    }
    assert_eq!(noted, [added.vgp()], "what is proved of it changed");
    let (numbered, live) = nodes(&two).unwrap();
    let fewer = Some((numbered, live.checked_add(1).unwrap()));
    assert_eq!(while_prepared, fewer, "its node went");
    assert!(two.finds(&GraphRead::Labels(added)).is_err(), "none");
    let again = grown(&two.run(&call));
    assert_eq!(again.vgp(), added.vgp());
    assert_ne!(again, added, "never one");
}

/// A call that failed read what it did, and changes nothing.
#[test]
fn a_call_that_fails_across_shards_only_read() {
    let two = Two::new("write-graph");
    let [a, _, c, _] = two.vertices;
    let call = calling(move |session| {
        let _linked = change(session, Change::AddEdge(Ends::new(a, FOLLOWS, c)))?;
        Ok(Interpreted::Failed(b"no".to_vec()))
    });
    let (reply, drawn) = two.run(&call).ran.unwrap();
    assert_eq!(reply, Interpreted::Failed(b"no".to_vec()));
    assert!(drawn.is_read_only() && !drawn.is_empty(), "{drawn:?}");
}

#[test]
fn a_claim_of_a_graph_on_no_shard_it_names_is_refused() {
    let mut two = Two::new("write-graph");
    let [_, b, c, _] = two.vertices;
    let call = looking([b, c]);
    let read = two.run(&call).read;
    let left = &two.sides[0];
    let shards = vec![(left.state.shard().keys().clone(), left.state.kv().version())];
    let ran = (Digest::component(b"doing").into(), Deadline::ZERO);
    let alone = Claim::new((SPACE, call), ran, read, shards).unwrap();
    let named = (TxnId::new(1), Primary::new(SPACE, Vec::new()), EXPIRES);
    let ahead = Ahead::new(named, alone, 0).unwrap();
    let refused = two.sides[0].apply(Command::Ahead(Box::new(ahead)));
    assert_eq!(refused, Outcome::Aborted(Abort::Unfounded(TxnId::new(1))));
}

/// The shard of a message's first key took it for them all, and answers as
/// it did then whoever sends it the call again, though not all its keys lie
/// there.
#[test]
fn a_message_taken_across_shards_is_answered_by_the_first_key_s() {
    let mut two = Two::split_at("m", "read:users/");
    let delivery = Delivery::new(MessageId::new([1; 20]), EXPIRES);
    let call = calling(|_| Ok(done())).with_shared(vec![b"users/".to_vec()]);
    let call = call.delivering(delivery);
    let sent = |held: &mut Two, at: usize| {
        let side = &mut held.sides[at];
        side.applied = side.applied.checked_add(1).unwrap();
        let command = Command::Call(call.clone());
        side.state.apply(Version::new(side.applied), command).sure()
    };
    let strays = sent(&mut two, 0);
    assert!(matches!(strays, Applied::Misrouted(_)), "{strays:?}");
    let read = two.run(&call).read;
    let claim = two.claim(&call, read);
    let prepared = two.prepare(1, &claim);
    assert!(is_prepared(&prepared), "{prepared:?}");
    two.commit(1);
    let taken = sent(&mut two, 0);
    let told = matches!(&taken, Applied::Data(Outcome::Called { reply, .. }) if *reply == done());
    assert!(told, "{taken:?}");
    let other = sent(&mut two, 1);
    assert!(matches!(other, Applied::Misrouted(_)), "{other:?}");
}

/// What a call asks for is awaited where the handler of its answer runs: a
/// call on another shard asks for nothing there, and may run across them.
#[test]
fn a_call_asks_only_for_what_its_shard_is_to_handle() {
    let area = b"app/notes/".to_vec();
    let mut two = Two::split_at([area.as_slice(), b"m"].concat(), "write-graph");
    let asking = |handled: &'static [u8]| {
        let name = procedure(move |session| {
            let timer = Outcall::to(Recipient::Later(EXPIRES), b"rang");
            session.call_out(timer.with_prefixes(vec![handled.to_vec()]));
            Ok(done())
        });
        Call::app(app(), name, vec![b"z".to_vec()], Vec::new())
    };
    let right = &mut two.sides[1];
    let elsewhere = right.call(asking(b"a"));
    assert_eq!(elsewhere, Outcome::Aborted(Abort::Ungraphed));
    assert_eq!(right.state.kv().outbox().count(), 0, "nothing of it stays");
    assert_eq!(right.call(asking(b"y")), right.replied());
    assert_eq!(right.state.kv().outbox().count(), 1);
}

/// A handler that may touch what lies elsewhere runs across shards, or is
/// dropped: never on the keys of one.
#[test]
fn an_answer_never_runs_a_handler_that_reaches_other_shards_on_one() {
    let area = b"app/notes/".to_vec();
    let mut two = Two::split_at([area.as_slice(), b"m"].concat(), "write-graph");
    let handler = procedure(|_| panic!("on one shard"));
    let asks = procedure(move |session| {
        let timer = Outcall::to(Recipient::Later(Deadline::ZERO), &handler);
        session.call_out(timer.with_prefixes(vec![b"a".to_vec(), b"z".to_vec()]));
        Ok(done())
    });
    let left = &mut two.sides[0];
    let asked = left.call(Call::app(app(), asks, vec![b"a".to_vec()], Vec::new()));
    assert_eq!(asked, left.replied());
    let (id, _) = left.state.kv().outbox().next().unwrap();
    let dropped = left.apply(Command::Outcalled(Outcalled::fired(id)));
    assert_eq!(dropped, Outcome::Aborted(Abort::Ungraphed));
    assert_eq!(left.state.kv().outbox().count(), 0, "awaited no more");
}

/// What a shard's apps did there goes with its keys to the shard it joins.
#[test]
fn a_message_taken_is_answered_by_the_shard_joined() {
    let two = Two::split_at("m", "read:users/");
    let ran = AtomicU32::new(0);
    let call = calling(move |_| {
        let before = ran.fetch_add(1, Ordering::Relaxed);
        Ok(Interpreted::Replied(before.to_be_bytes().to_vec()))
    });
    let call = call.delivering(Delivery::new(MessageId::new([1; 20]), EXPIRES));
    let first = Interpreted::Replied(0_u32.to_be_bytes().to_vec());
    let [mut low, mut high] = two.sides;
    let taken = low.call(call.clone());
    let told =
        |outcome: &Outcome| matches!(outcome, Outcome::Called { reply, .. } if *reply == first);
    assert!(told(&taken), "{taken:?}");
    high.state.join(&low.state).unwrap();
    high.applied = high.state.kv().version().get();
    let again = high.call(call);
    assert!(told(&again), "{again:?}");
}
