//! What `Direct` and `Snapshot` send for a graph.

use super::*;

/// The answer of a shard that prepared a part at `stamp`.
fn readied(stamp: Stamp) -> Outcome {
    Outcome::Prepared {
        version: stamp.version(),
        moments: Moments::past(stamp.moment()),
    }
}

/// A vertex added to partition `vgp`.
fn add_node(vgp: u32) -> oleaph_graph::Change {
    oleaph_graph::Change::AddNode {
        vgp: oleaph_graph::Vgp::new(vgp),
        labels: Vec::new(),
    }
}

fn graphed(answer: oleaph_graph::Answer) -> Reply {
    Reply::Applied(Outcome::Graphed {
        at: Version::new(5),
        answer,
    })
}

fn change_graph(
    shards: &Scripted,
    change: oleaph_graph::Change,
) -> Result<oleaph_graph::Answer, Error> {
    Direct::new(shards)
        .change_graph(SpaceId::DEFAULT, change)
        .now_or_never()
        .expect("ready")
}

#[test]
fn a_change_to_the_graph_is_one_command_on_its_partitions_shard() {
    let refused = oleaph_graph::Answer::Refused(oleaph_graph::Refusal::ReservedLabel);
    let shards = Scripted::new([misrouted(), graphed(refused)]);
    assert_eq!(change_graph(&shards, add_node(7)), Ok(refused), "answered");
    assert_eq!(
        *shards.calls.lock(),
        [
            Call::Propose(Command::Graph(add_node(7))),
            Call::Propose(Command::Graph(add_node(7)))
        ],
        "tried again past a split"
    );
    let committed = Scripted::new([Reply::Applied(Outcome::Committed(Version::new(5)))]);
    assert!(
        matches!(change_graph(&committed, add_node(7)), Err(Error::Failed(_))),
        "a change to the graph is answered by the graph"
    );
}

#[test]
fn a_change_to_a_partition_beyond_the_last_is_refused_unsent() {
    let shards = Scripted::default();
    let refused = change_graph(&shards, add_node(oleaph_graph::Vgp::NOWHERE.get()));
    assert!(
        matches!(refused, Err(Error::Failed(_))),
        "no such partition"
    );
    assert!(shards.calls.lock().is_empty(), "nothing sent");
}

/// An edge from partition 1 to 9, and the start of partition 8, from which on
/// a second shard holds them.
fn edge_across() -> (oleaph_graph::Ends, [u8; 6]) {
    let vertex = |vgp| {
        let node = lara_graph::NodeId::from(0_u32);
        oleaph_graph::GlobalVertexId::new(oleaph_graph::Vgp::new(vgp), node)
    };
    let ends = oleaph_graph::Ends::new(vertex(1), lara_graph::EdgeLabel::new(0), vertex(9));
    let middle = oleaph_storage::group::beside(oleaph_graph::Vgp::new(8));
    (ends, middle)
}

/// Two shards that answer so, once each says it holds its half of the keys.
fn two(replies: impl IntoIterator<Item = Reply>) -> Scripted {
    let (_, middle) = edge_across();
    let begun = |id, start: Vec<u8>, end| Reply::Begun {
        shard: Shard::new(
            SpaceId::DEFAULT,
            ShardId::new(id),
            Span::new(start, end).unwrap(),
            Epoch::ZERO,
        ),
        at: Version::new(4),
    };
    let before = End::Before(middle.to_vec());
    let begins = [
        begun(1, Vec::new(), before),
        begun(2, middle.to_vec(), End::Unbounded),
    ];
    Scripted {
        second: Some(Vec::leak(middle.to_vec())),
        ..Scripted::new(begins.into_iter().chain(replies))
    }
}

/// The edges of each part `shards` were asked to prepare.
fn edges_prepared(shards: &Scripted) -> Vec<Vec<oleaph_graph::EdgeIntent>> {
    let calls = std::mem::take(&mut *shards.calls.lock());
    let parts = calls.into_iter().filter_map(|call| {
        let part = if let Call::Propose(Command::Prepare(prepare)) = &call {
            prepare.part()
        } else if let Call::Propose(Command::Whole(whole)) = &call {
            whole.prepare().part()
        } else {
            return None;
        };
        Some(part.edges().iter().copied().collect())
    });
    parts.collect()
}

fn applied(outcome: Outcome) -> Reply {
    Reply::Applied(outcome)
}

#[test]
fn an_edge_between_two_shards_is_changed_at_each_end_in_two_phases() {
    use oleaph_graph::{Answer as Graph, Applied, Change, EdgeIntent, Removed};
    let (ends, _) = edge_across();
    let stamp = |moment| Stamp::new(Version::new(5), Deadline::from_millis(moment));
    let commits = [
        applied(readied(stamp(6))),
        applied(readied(stamp(8))),
        applied(Outcome::Decided(stamp(9))),
        applied(Outcome::Decided(stamp(9))),
    ];
    let cases = [
        (
            Change::AddEdge(ends),
            EdgeIntent::link(ends),
            Applied::Linked,
        ),
        (
            Change::RemoveEdge(ends),
            EdgeIntent::unlink(ends),
            Applied::Unlinked(Removed::Gone),
        ),
    ];
    for (change, whole, done) in cases {
        let shards = two(commits.clone());
        assert_eq!(change_graph(&shards, change), Ok(Graph::Applied(done)));
        let [leaving, entering] = whole.halves();
        assert_eq!(edges_prepared(&shards), [vec![leaving], vec![entering]]);
    }
}

#[test]
fn a_change_a_shards_graph_refuses_is_answered_so() {
    use oleaph_graph::{Answer as Graph, Applied, Change, Refusal, Removed};
    let (ends, _) = edge_across();
    let rolled_back = applied(Outcome::Aborted(Abort::RolledBack(TxnId::new(1))));
    let cases = [
        (
            Refusal::Absent,
            Graph::Applied(Applied::Unlinked(Removed::Absent)),
        ),
        (
            Refusal::ReservedLabel,
            Graph::Refused(Refusal::ReservedLabel),
        ),
    ];
    for (refusal, answer) in cases {
        let refused = applied(Outcome::Aborted(Abort::Graph(refusal)));
        let prepared = applied(Outcome::Prepared {
            version: Version::new(5),
            moments: Moments::past(Deadline::from_millis(6)),
        });
        let shards = two([refused, prepared, rolled_back.clone(), rolled_back.clone()]);
        assert_eq!(change_graph(&shards, Change::RemoveEdge(ends)), Ok(answer));
    }
}

#[test]
fn what_a_shard_could_never_hear_the_end_of_is_not_tried_again() {
    let (ends, middle) = edge_across();
    let stamp = Stamp::new(Version::new(5), Deadline::from_millis(6));
    let abort = Abort::Unheard(SpaceId::DEFAULT);
    let rolled_back = applied(Outcome::Aborted(Abort::RolledBack(TxnId::new(1))));
    let refusing = || {
        two([
            applied(Outcome::Aborted(abort.clone())),
            applied(readied(stamp)),
            rolled_back.clone(),
            rolled_back.clone(),
        ])
    };
    let changed = change_graph(&refusing(), oleaph_graph::Change::RemoveEdge(ends));
    assert_eq!(changed, Err(Error::Refused(abort.clone())), "a change");
    let batch = WriteBatch::new().put([0], "1").put(middle, "2");
    let written = Direct::new(&refusing())
        .write(SpaceId::DEFAULT, batch)
        .now_or_never()
        .expect("ready");
    assert_eq!(written, Err(Error::Refused(abort)), "a batch");
}

#[test]
fn a_change_across_shards_tries_again_past_a_part_in_its_way() {
    use oleaph_graph::{Answer as Graph, Applied, Change};
    let (ends, _) = edge_across();
    let stamp = Stamp::new(Version::new(5), Deadline::from_millis(9));
    let held = Abort::Held {
        by: TxnId::new(7),
        primary: Primary::new(SpaceId::DEFAULT, "a"),
        deadline: Deadline::from_millis(1_000),
    };
    let rolled_back = applied(Outcome::Aborted(Abort::RolledBack(TxnId::new(1))));
    let first = [
        applied(Outcome::Aborted(held)),
        applied(readied(stamp)),
        rolled_back.clone(),
        rolled_back,
        Reply::Fate(oleaph_storage::Fate::Open),
    ];
    let shards = two(first);
    let again = two([
        applied(readied(stamp)),
        applied(readied(stamp)),
        applied(Outcome::Decided(stamp)),
        applied(Outcome::Decided(stamp)),
    ]);
    shards.replies.lock().append(&mut again.replies.lock());
    let linked = change_graph(&shards, Change::AddEdge(ends));
    assert_eq!(linked, Ok(Graph::Applied(Applied::Linked)));
    assert_eq!(shards.pauses.lock().len(), 1, "after a while");
    let silent = two([applied(readied(stamp)), applied(readied(stamp))]);
    let unknown = change_graph(&silent, Change::AddEdge(ends));
    assert_eq!(unknown, Err(Error::Uncertain), "no word of the decision");
}

/// Many changes go in one transaction, each to the shards that hold its
/// ends, which is tried again until it is made or the graph refuses one.
#[test]
fn many_changes_to_edges_are_one_transaction() {
    use oleaph_graph::{EdgeIntent, EdgeIntents, Refusal};
    let (ends, _) = edge_across();
    let within = EdgeIntent::link(oleaph_graph::Ends::new(
        ends.from(),
        ends.label(),
        ends.from(),
    ));
    let between = EdgeIntent::link(ends);
    let changes: EdgeIntents = [between, within, between].into_iter().collect();
    let change = |replies: Vec<Reply>| {
        let shards = two([]);
        *shards.replies.lock() = Scripted::new(replies).replies.into_inner();
        let changing = Direct::new(&shards).change_edges(SpaceId::DEFAULT, &changes);
        (changing.now_or_never().unwrap(), shards)
    };

    let (made, shards) = change(transacted(None));
    assert_eq!(made, Ok(Ok(())));
    let [leaving, entering] = between.halves();
    let parts = [vec![within, leaving, leaving], vec![entering, entering]];
    assert_eq!(edges_prepared(&shards), parts);

    let missing = Refusal::ReservedLabel;
    let (refused, _) = change(transacted(Some(missing)));
    assert_eq!(refused, Ok(Err(missing)), "not tried again");

    let stamp = Stamp::new(Version::new(5), Deadline::from_millis(9));
    let locked = Abort::Locked {
        key: b"a".to_vec(),
        by: TxnId::new(7),
        primary: Primary::new(SpaceId::DEFAULT, "a"),
        deadline: Deadline::from_millis(1_000),
    };
    let rolled_back = applied(Outcome::Aborted(Abort::RolledBack(TxnId::new(1))));
    let begun = transacted(None).into_iter().take(2);
    let in_the_way = begun.chain([
        applied(Outcome::Aborted(locked)),
        applied(readied(stamp)),
        rolled_back.clone(),
        rolled_back,
        Reply::Fate(oleaph_storage::Fate::Open),
    ]);
    let (late, waited) = change(in_the_way.chain(transacted(None)).collect());
    assert_eq!(late, Ok(Ok(())));
    assert_eq!(waited.pauses.lock().len(), 1, "after a while");
    assert_eq!(edges_prepared(&waited).len(), 4, "both parts, twice");

    let (unknown, _) = change(transacted(None).into_iter().take(4).collect());
    assert_eq!(unknown, Err(Error::Uncertain), "no word of the decision");
}

#[test]
fn an_edge_on_one_shard_goes_whole_into_a_transaction() {
    use oleaph_graph::EdgeIntent;
    let (ends, _) = edge_across();
    let back = EdgeIntent::link(oleaph_graph::Ends::new(
        ends.from(),
        ends.label(),
        ends.from(),
    ));
    let shards = two([]);
    let mut across = crate::across::Coordinator::new(&shards).begin(SpaceId::DEFAULT);
    let changed = across.change_edge_in(SpaceId::DEFAULT, back).now_or_never();
    assert_eq!(changed, Some(Ok(())));
    let committed = across.commit().now_or_never();
    assert_eq!(committed, Some(crate::Transacted::Unknown), "no answer");
    assert_eq!(edges_prepared(&shards), [vec![back]]);
}

/// What the shards answer to one transaction across them, once each says
/// which keys it holds: that each part prepares, and it commits; or, given
/// `refusal`, that the second shard's part is refused, and it aborts, which
/// only the first is left to be told.
fn transacted(refusal: Option<oleaph_graph::Refusal>) -> Vec<Reply> {
    let stamp = Stamp::new(Version::new(5), Deadline::from_millis(9));
    let (prepared, decided) = (readied(stamp), Outcome::Decided(stamp));
    let committed = || [prepared.clone(), prepared.clone(), decided.clone(), decided];
    let aborted = |why| {
        let rolled_back = Abort::RolledBack(TxnId::new(1));
        let refused = [Abort::Graph(why), rolled_back].map(Outcome::Aborted);
        std::iter::once(prepared.clone()).chain(refused).collect()
    };
    let outcomes: Vec<Outcome> = refusal.map_or_else(|| committed().into(), aborted);
    let shards = two(outcomes.into_iter().map(applied));
    let mut replies = shards.replies.lock();
    replies.drain(..).collect()
}

/// Two shards that answer `replies`, asked to remove `vertex`: what it came
/// to, and what they were asked to prepare and to read, in order.
fn removing(
    replies: impl IntoIterator<Item = Reply>,
    vertex: oleaph_graph::GlobalVertexId,
) -> (Result<oleaph_graph::Answer, Error>, Scripted) {
    let (_, middle) = edge_across();
    let shards = Scripted {
        second: Some(Vec::leak(middle.to_vec())),
        ..Scripted::new(replies)
    };
    let answer = change_graph(&shards, oleaph_graph::Change::RemoveNode(vertex));
    (answer, shards)
}

/// How many edges each read of the edges at `vertex` asked for.
fn asked(shards: &Scripted, vertex: oleaph_graph::GlobalVertexId) -> Vec<u32> {
    let calls = shards.calls.lock().clone();
    let reads = calls.iter().filter_map(|call| {
        let Call::LatestGraph(oleaph_graph::GraphRead::Incident(at, most)) = call else {
            return None;
        };
        assert_eq!(*at, vertex, "of the vertex to remove");
        Some(*most)
    });
    reads.collect()
}

/// What each part `shards` were asked to prepare does to the graph.
fn intents(shards: &Scripted) -> Vec<oleaph_graph::EdgeIntents> {
    let calls = shards.calls.lock().clone();
    let parts = calls.iter().filter_map(|call| {
        let Call::Propose(Command::Prepare(prepare)) = call else {
            return None;
        };
        Some(prepare.part().edges().clone())
    });
    parts.collect()
}

/// The parts of the removal of the vertex `ends` leave, on its shard and on
/// that of the other end.
fn shares(ends: oleaph_graph::Ends) -> [oleaph_graph::EdgeIntents; 2] {
    let removal = oleaph_graph::Removal::new(ends.from(), [ends.to().vgp()]);
    [ends.from(), ends.to()].map(|end| removal.share(|vgp| vgp == end.vgp()).into())
}

const fn incident(edges: Vec<oleaph_graph::Ends>) -> Reply {
    Reply::Graph(Ok(oleaph_graph::Found::Incident(edges)))
}

#[test]
fn a_vertex_with_no_edge_elsewhere_is_removed_in_one_command() {
    use oleaph_graph::{Answer as Graph, Applied, Change};
    let (ends, _) = edge_across();
    let removed = Graph::Applied(Applied::Removed);
    let (answer, shards) = removing([graphed(removed)], ends.from());
    assert_eq!(answer, Ok(removed));
    let sent = Call::Propose(Command::Graph(Change::RemoveNode(ends.from())));
    assert_eq!(*shards.calls.lock(), [sent]);
}

#[test]
fn a_vertex_with_edges_elsewhere_is_removed_across_the_shards() {
    use oleaph_graph::{Answer as Graph, Applied, MOST_EDGES, Refusal};
    let (ends, _) = edge_across();
    let scattered = Refusal::Scattered(ends.from());
    let before = || [graphed(Graph::Refused(scattered)), incident(vec![ends])];
    let (answer, shards) = removing(before().into_iter().chain(transacted(None)), ends.from());
    assert_eq!(answer, Ok(Graph::Applied(Applied::Removed)));
    assert_eq!(asked(&shards, ends.from()), [MOST_EDGES]);
    assert_eq!(intents(&shards), shares(ends));
    assert!(shards.pauses.lock().is_empty(), "nothing in the way");

    // An edge to yet another partition came after its edges were read.
    let again = [incident(vec![ends, ends])];
    let replies = before()
        .into_iter()
        .chain(transacted(Some(scattered)))
        .chain(again)
        .chain(transacted(None));
    let (later, twice) = removing(replies, ends.from());
    assert_eq!(later, Ok(Graph::Applied(Applied::Removed)));
    assert_eq!(asked(&twice, ends.from()), [MOST_EDGES; 2], "read again");
    assert_eq!(twice.pauses.lock().len(), 1, "after a while");
}

#[test]
fn a_vertex_gone_meanwhile_is_told_so() {
    use oleaph_graph::{Answer as Graph, Failure, Refusal};
    let (ends, _) = edge_across();
    let scattered = graphed(Graph::Refused(Refusal::Scattered(ends.from())));
    let missing = Refusal::Failed {
        vgp: ends.from().vgp(),
        failure: Failure::Missing,
    };
    let unread = [scattered.clone(), Reply::Graph(Err(missing))];
    let (answer, _) = removing(unread, ends.from());
    assert_eq!(answer, Ok(Graph::Refused(missing)), "as its edges are read");
    let unremoved = [scattered, incident(vec![ends])]
        .into_iter()
        .chain(transacted(Some(missing)));
    let (later, _) = removing(unremoved, ends.from());
    assert_eq!(later, Ok(Graph::Refused(missing)), "as it is removed");
}

/// Edges are taken from a vertex of too many, as many at once as it is
/// asked for, until those read are all there were.
#[test]
fn a_vertex_of_too_many_edges_is_thinned_before_it_goes() {
    use oleaph_graph::{Answer as Graph, Applied, EdgeIntent, EdgeIntents, MOST_EDGES, Refusal};
    let (ends, _) = edge_across();
    let crowded = Refusal::Crowded(ends.from());
    let far = |node| {
        let to = oleaph_graph::GlobalVertexId::new(ends.to().vgp(), lara_graph::NodeId::new(node));
        oleaph_graph::Ends::new(ends.from(), ends.label(), to)
    };
    let many: Vec<_> = (0..4_096).map(far).collect();
    let replies = [graphed(Graph::Refused(crowded)), incident(many.clone())]
        .into_iter()
        .chain(transacted(None))
        .chain([incident(vec![ends, ends])])
        .chain(transacted(None))
        .chain([incident(vec![ends])])
        .chain(transacted(None));
    let (answer, shards) = removing(replies, ends.from());
    assert_eq!(answer, Ok(Graph::Applied(Applied::Removed)));
    assert_eq!(asked(&shards, ends.from()), [4_096, 4_096, MOST_EDGES]);
    let halves = |edges: &[oleaph_graph::Ends]| {
        [0, 1].map(|end| {
            let unlinks = edges.iter().filter_map(|each| {
                let halves = EdgeIntent::unlink(*each).halves();
                halves.get(end).copied()
            });
            unlinks.collect::<EdgeIntents>()
        })
    };
    let expected = [halves(&many), halves(&[ends]), shares(ends)];
    assert_eq!(intents(&shards), expected.concat(), "one of two alike");
    assert!(shards.pauses.lock().is_empty(), "nothing in the way");
}

/// A read of neighbors that found `vertices`.
const fn neighbors(vertices: Vec<oleaph_graph::GlobalVertexId>) -> oleaph_graph::Found {
    oleaph_graph::Found::Neighbors(vertices)
}

#[test]
fn a_vertexs_neighbors_are_read_from_its_partitions_shard() {
    let vertex = oleaph_graph::GlobalVertexId::new(
        oleaph_graph::Vgp::new(3),
        lara_graph::NodeId::from(1_u32),
    );
    let read = oleaph_graph::Neighbors::new(
        vertex,
        lara_graph::EdgeLabel::new(0),
        lara_graph::Direction::Outgoing,
    );
    let shards = Scripted::new([misrouted(), Reply::Graph(Ok(neighbors(vec![vertex])))]);
    let found = Direct::new(&shards)
        .read_graph(SpaceId::DEFAULT, read)
        .now_or_never()
        .expect("ready");
    assert_eq!(found, Ok(Ok(vec![vertex])), "found");
    assert_eq!(
        *shards.calls.lock(),
        [
            Call::LatestGraph(oleaph_graph::GraphRead::Neighbors(read)),
            Call::LatestGraph(oleaph_graph::GraphRead::Neighbors(read))
        ],
        "tried again past a split"
    );
    let beyond = oleaph_graph::Neighbors::new(
        oleaph_graph::GlobalVertexId::new(
            oleaph_graph::Vgp::NOWHERE,
            lara_graph::NodeId::from(1_u32),
        ),
        lara_graph::EdgeLabel::new(0),
        lara_graph::Direction::Outgoing,
    );
    let unsent = Scripted::new([]);
    let refused = Direct::new(&unsent)
        .read_graph(SpaceId::DEFAULT, beyond)
        .now_or_never()
        .expect("ready");
    assert!(
        matches!(refused, Err(Error::Failed(_))),
        "no such partition"
    );
    assert!(unsent.calls.lock().is_empty(), "nothing sent");
    let failed = Scripted::new([Reply::Failed("down".to_owned())]);
    let answered = Direct::new(&failed)
        .read_graph(SpaceId::DEFAULT, read)
        .now_or_never()
        .expect("ready");
    assert_eq!(
        answered,
        Err(Error::Failed("down".to_owned())),
        "not tried again"
    );
    let another = Scripted::new([Reply::Graph(Ok(oleaph_graph::Found::Degree(1)))]);
    let wrong = Direct::new(&another)
        .read_graph(SpaceId::DEFAULT, read)
        .now_or_never()
        .expect("ready");
    assert!(matches!(wrong, Err(Error::Failed(_))), "no answer to it");
}

/// Vertex `node` of partition `vgp`.
fn vertex(vgp: u32, node: u32) -> oleaph_graph::GlobalVertexId {
    oleaph_graph::GlobalVertexId::new(oleaph_graph::Vgp::new(vgp), lara_graph::NodeId::new(node))
}

const FOLLOWS: crate::Step = crate::Step::new(
    lara_graph::EdgeLabel::new(2),
    lara_graph::Direction::Outgoing,
);

/// Where `steps` lead from `vertices`, at the clock's 100.
fn walk(vertices: &[oleaph_graph::GlobalVertexId], steps: &[crate::Step]) -> Call {
    let walk = crate::Walk::new(vertices.to_vec(), steps.to_vec());
    let looks = vec![crate::Look::Walk(walk)];
    Call::AsOf(crate::AsOf::new(Deadline::from_millis(100), looks))
}

/// One hop of [`FOLLOWS`] from `vertices`.
fn hop(vertices: &[oleaph_graph::GlobalVertexId]) -> Call {
    walk(vertices, &[FOLLOWS])
}

/// Both hops of [`FOLLOWS`] from `vertices`.
fn both(vertices: &[oleaph_graph::GlobalVertexId]) -> Call {
    walk(vertices, &[FOLLOWS, FOLLOWS])
}

/// A walk that took `taken` hops and came to `reached`.
fn came(taken: u32, reached: Vec<oleaph_graph::GlobalVertexId>) -> Reply {
    let walked = crate::Walked::new(taken, Ok(reached));
    Reply::AsOf(vec![crate::Sight::Walked(walked)])
}

type Reached = Result<Result<Vec<oleaph_graph::GlobalVertexId>, oleaph_graph::Refusal>, Error>;

/// Where two hops of [`FOLLOWS`] on `shards` lead from `starts`.
fn two_hops(shards: &Scripted, starts: &[oleaph_graph::GlobalVertexId]) -> Reached {
    let reached = crate::Snapshot::now(shards, SpaceId::DEFAULT)
        .follow(starts.iter().copied(), &[FOLLOWS, FOLLOWS])
        .now_or_never()
        .unwrap_or(Err(Error::Unanswered))?;
    Ok(reached.map(|reached| reached.into_iter().collect()))
}

#[test]
fn a_traversal_reads_every_hop_as_of_one_moment() {
    let now = crate::Snapshot::now(&Scripted::default(), SpaceId::DEFAULT).moment();
    assert_eq!(now, Deadline::from_millis(100), "the coordinators' clock");
    let [a, b, c, d] = [vertex(1, 1), vertex(1, 2), vertex(9000, 1), vertex(9000, 2)];
    let shards = Scripted {
        // Where partition 8192 starts.
        second: Some(&[0xFF, 0xFE, 0, 0, 0x20, 0x00]),
        ..Scripted::new([came(1, vec![b, c]), came(1, vec![d]), came(1, vec![a, d])])
    };
    assert_eq!(two_hops(&shards, &[a]), Ok(Ok(vec![a, d])), "each once");
    assert_eq!(
        *shards.calls.lock(),
        [both(&[a]), hop(&[b]), hop(&[c])],
        "one call to each shard a hop, once there are several"
    );
}

#[test]
fn a_snapshot_asks_again_only_for_what_it_did_not_read() {
    let [a, c] = [vertex(1, 1), vertex(9000, 1)];
    let open = Unsettled::Open {
        closed: Deadline::from_millis(99),
    };
    let shards = Scripted {
        second: Some(&[0xFF, 0xFE, 0, 0, 0x20, 0x00]),
        ..Scripted::new([
            came(1, Vec::new()),
            Reply::Unsettled(open),
            misrouted(),
            came(1, Vec::new()),
        ])
    };
    assert_eq!(two_hops(&shards, &[a, c]), Ok(Ok(Vec::new())));
    assert_eq!(
        *shards.calls.lock(),
        [hop(&[a]), hop(&[c]), hop(&[c]), hop(&[c])]
    );
    assert_eq!(shards.pauses.lock().len(), 2, "it waited before each");
}

#[test]
fn a_snapshot_a_shard_forgot_or_answers_wrongly_fails() {
    let a = vertex(1, 1);
    let forgotten = Scripted::new([Reply::Unsettled(Unsettled::Forgotten)]);
    assert_eq!(
        two_hops(&forgotten, &[a]),
        Err(Error::Unsettled(Unsettled::Forgotten)),
        "a new one may be read"
    );
    let missing = oleaph_graph::Refusal::Unheld(oleaph_graph::Vgp::new(1));
    let stopped = crate::Walked::new(1, Err(missing));
    let refused = Scripted::new([Reply::AsOf(vec![crate::Sight::Walked(stopped)])]);
    assert_eq!(
        two_hops(&refused, &[a]),
        Ok(Err(missing)),
        "why it read none"
    );
    let short = Reply::AsOf(Vec::new());
    let odd = Reply::AsOf(vec![crate::Sight::Value(None)]);
    for reply in [short, odd, came(0, vec![a]), came(3, vec![a])] {
        let shards = Scripted::new([reply.clone()]);
        let failed = two_hops(&shards, &[a]);
        assert!(matches!(failed, Err(Error::Failed(_))), "{reply:?}");
    }
}

#[test]
fn a_snapshot_resolves_the_expired_transaction_in_its_way() {
    let a = vertex(1, 1);
    let held = Abort::Held {
        by: TxnId::new(3),
        primary: Primary::new(SpaceId::DEFAULT, "a"),
        deadline: Deadline::from_millis(50),
    };
    let aborted = || Reply::Applied(Outcome::Aborted(Abort::RolledBack(TxnId::new(3))));
    let shards = Scripted::new([
        Reply::Refused(held),
        aborted(),
        aborted(),
        came(2, Vec::new()),
    ]);
    assert_eq!(two_hops(&shards, &[a]), Ok(Ok(Vec::new())));
    let is_decision = |call: &&Call| matches!(call, Call::Propose(Command::Decide(_)));
    let decided = shards.calls.lock().iter().filter(is_decision).count();
    assert_eq!(decided, 2, "at its primary, then where it was held");
}

type Added = Result<Result<oleaph_graph::GlobalVertexId, oleaph_graph::Refusal>, Error>;

/// Adds a vertex near vertices in `partitions`.
fn add_vertex(shards: &Scripted, partitions: &[u32]) -> Added {
    let neighbors: Vec<_> = partitions
        .iter()
        .copied()
        .map(|vgp| vertex(vgp, 0))
        .collect();
    Direct::new(shards)
        .add_vertex(
            SpaceId::DEFAULT,
            &[lara_graph::NodeLabel::new(4)],
            &neighbors,
        )
        .now_or_never()
        .expect("ready")
}

/// Where the vertex of the last command `shards` were sent may go.
fn placed(shards: &Scripted) -> oleaph_graph::Place {
    let last = shards.calls.lock().pop();
    match last {
        Some(Call::Propose(Command::Graph(oleaph_graph::Change::PlaceNode { place, labels }))) => {
            assert_eq!(labels, [lara_graph::NodeLabel::new(4)], "its labels");
            place
        }
        other => panic!("no vertex: {other:?}"),
    }
}

#[test]
fn a_vertex_goes_to_the_shard_with_the_most_neighbors() {
    use oleaph_graph::{Applied, Opening, Place, Vgp};
    let near = |partitions: &[u32], otherwise| {
        Place::near(
            partitions.iter().copied().map(Vgp::new),
            Vgp::new(otherwise),
        )
    };
    let added = || graphed(oleaph_graph::Answer::Applied(Applied::Added(vertex(3, 0))));
    // Partitions from 8 on are on the second shard.
    let (_, middle) = edge_across();
    let shards = Scripted {
        second: Some(Vec::leak(middle.to_vec())),
        ..Scripted::new([added(), added(), added(), added(), added()])
    };
    // What the shards draw is the same each time.
    let drawn = Vgp::drawn(1).get();
    assert_eq!(add_vertex(&shards, &[]), Ok(Ok(vertex(3, 0))), "answered");
    let anywhere = Place::anywhere(Vgp::new(drawn), Opening::One, |vgp| vgp.get() >= 8);
    assert_ne!(
        anywhere,
        Place::from(Vgp::new(drawn)),
        "or in a coarser one"
    );
    assert_eq!(placed(&shards), anywhere, "of those the shard holds");
    assert!(add_vertex(&shards, &[9, 1, 2, 9, 70, 1, 1]).is_ok());
    assert_eq!(
        placed(&shards),
        near(&[1, 1, 1, 2], 1 ^ (drawn & 0x3f)),
        "the first of as many"
    );
    assert!(add_vertex(&shards, &[9, 1, 2, 9, 70]).is_ok());
    let close = 9 ^ (drawn & 0x3f);
    assert!(close > 9, "on the second shard: {close}");
    assert_eq!(placed(&shards), near(&[9, 9, 70], close), "the most");
    assert!(add_vertex(&shards, &[63]).is_ok());
    let closer = 63 ^ (drawn & 0x3f);
    assert!((9..63).contains(&closer), "on the second shard: {closer}");
    assert_eq!(placed(&shards), near(&[63], closer), "another close by");
}

#[test]
fn a_vertex_the_graph_refuses_is_told_and_another_answer_is_no_vertex() {
    let refusal = oleaph_graph::Refusal::ReservedLabel;
    let refused = Scripted::new([misrouted(), graphed(oleaph_graph::Answer::Refused(refusal))]);
    assert_eq!(add_vertex(&refused, &[1]), Ok(Err(refusal)), "past a split");
    let linked = oleaph_graph::Answer::Applied(oleaph_graph::Applied::Linked);
    let odd = add_vertex(&Scripted::new([graphed(linked)]), &[1]);
    assert!(matches!(odd, Err(Error::Failed(_))), "{odd:?}");
    let shards = Scripted::default();
    let beyond = add_vertex(&shards, &[oleaph_graph::Vgp::NOWHERE.get()]);
    assert!(matches!(beyond, Err(Error::Failed(_))), "no such partition");
    assert!(shards.calls.lock().is_empty(), "nothing sent");
}

/// A vertex whose edges change as it is removed is looked at again.
#[test]
fn a_vertex_whose_edges_changed_is_read_again() {
    use oleaph_graph::{Answer as Graph, Applied, MOST_EDGES, Refusal};
    let (ends, _) = edge_across();
    let crowded = Refusal::Crowded(ends.from());
    let scattered = Refusal::Scattered(ends.from());
    // It got too many edges since they were read, and then lost one just
    // before it was taken.
    let replies = [graphed(Graph::Refused(scattered)), incident(vec![ends])]
        .into_iter()
        .chain(transacted(Some(crowded)))
        .chain([incident(vec![ends])])
        .chain(transacted(Some(Refusal::Absent)))
        .chain([incident(vec![ends])])
        .chain(transacted(None))
        .chain([incident(vec![ends])])
        .chain(transacted(None));
    let (answer, shards) = removing(replies, ends.from());
    assert_eq!(answer, Ok(Graph::Applied(Applied::Removed)));
    assert_eq!(
        asked(&shards, ends.from()),
        [MOST_EDGES, 4_096, 4_096, MOST_EDGES]
    );
    assert_eq!(shards.pauses.lock().len(), 2, "after a while each");
}

/// The start of partition 5, where the second shard of [`Scripted`]
/// begins.
const HALF: &[u8] = &[0xFF, 0xFE, 0, 0, 0, 5];

/// How many vertices fill a page.
const FULL: usize = 1 << 14;

/// The page of vertices that carry `label` in the partitions of `vgps`,
/// after `rest` if any came before, asked for at the clock's 100.
fn listing(
    vgps: std::ops::RangeInclusive<u32>,
    last: Option<oleaph_graph::GlobalVertexId>,
) -> Call {
    let [first, through] = [*vgps.start(), *vgps.end()].map(oleaph_graph::Vgp::new);
    let label = Some(lara_graph::NodeLabel::new(3));
    let whole = oleaph_graph::Roster::new(label, first..=through, oleaph_graph::Roster::MOST);
    // A page that is full leaves what comes after its last vertex.
    let roster = last.map_or(Some(whole), |vertex| whole.rest(&vec![vertex; FULL]));
    let looks = vec![crate::Look::Vertices(roster.expect("some is left"))];
    Call::AsOf(crate::AsOf::new(Deadline::from_millis(100), looks))
}

#[test]
fn a_snapshot_lists_the_vertices_of_every_shard_page_by_page() {
    let page = |found| Reply::AsOf(vec![crate::Sight::Vertices(found)]);
    let last = vertex(2, 8);
    let full = vec![last; FULL];
    let shards = Scripted {
        second: Some(HALF),
        ..Scripted::new([
            page(full.clone()),
            page(vec![vertex(6, 1)]),
            page(vec![vertex(4, 0)]),
        ])
    };
    let label = Some(lara_graph::NodeLabel::new(3));
    let snapshot = crate::Snapshot::now(&shards, SpaceId::DEFAULT);
    let listed = snapshot.vertices(label).now_or_never().expect("ready");
    let listed = listed.expect("listed");
    assert_eq!(listed.len(), full.len() + 2, "every page");
    assert_eq!(
        listed.last_chunk(),
        Some(&[last, vertex(4, 0), vertex(6, 1)]),
        "in order"
    );
    assert_eq!(
        *shards.calls.lock(),
        [
            listing(0..=4, None),
            listing(5..=oleaph_graph::Vgp::LAST.get(), None),
            listing(0..=4, Some(last))
        ],
        "what was left of the first shard's"
    );
}

#[test]
fn a_snapshot_asks_again_for_the_vertices_of_partitions_that_moved() {
    let page = |found| Reply::AsOf(vec![crate::Sight::Vertices(found)]);
    let shards = Scripted {
        second: Some(HALF),
        ..Scripted::new([
            page(vec![vertex(1, 1)]),
            Reply::Misrouted(shard()),
            page(vec![]),
        ])
    };
    let snapshot = crate::Snapshot::now(&shards, SpaceId::DEFAULT);
    let label = Some(lara_graph::NodeLabel::new(3));
    let listed = snapshot.vertices(label).now_or_never().expect("ready");
    assert_eq!(listed.ok(), Some(vec![vertex(1, 1)]));
    let again = shards.calls.lock().last().cloned();
    assert_eq!(
        again,
        Some(listing(5..=oleaph_graph::Vgp::LAST.get(), None)),
        "that alone"
    );
    assert_eq!(shards.pauses.lock().len(), 1, "after a pause");
    let wrong = Scripted::new([Reply::AsOf(vec![crate::Sight::Value(None)])]);
    let unfit = crate::Snapshot::now(&wrong, SpaceId::DEFAULT);
    let refused = unfit.vertices(None).now_or_never().expect("ready");
    assert!(matches!(refused, Err(Error::Failed(_))), "{refused:?}");
}

#[test]
fn a_snapshot_has_each_shard_find_the_vertices_that_have_an_edge() {
    let page = |found| Reply::AsOf(vec![crate::Sight::Vertices(found)]);
    let shards = Scripted {
        second: Some(HALF),
        ..Scripted::new([page(vec![vertex(2, 8); FULL]), page(vec![vertex(6, 1)])])
    };
    let label = Some(lara_graph::NodeLabel::new(3));
    let snapshot = crate::Snapshot::now(&shards, SpaceId::DEFAULT);
    let all = [crate::Snapshot::<Scripted>::roster(label)];
    let tied = snapshot.tied(&all).now_or_never().expect("ready");
    let (listed, rest) = tied.expect("listed");
    let listed: Vec<_> = listed.into_iter().map(|(_, found)| found.len()).collect();
    assert_eq!(
        (listed, rest.len()),
        (vec![FULL, 1], 1),
        "one is left to go on with"
    );
    for call in shards.calls.lock().iter() {
        let Call::AsOf(asked) = call else {
            panic!("{call:?} asks for something else");
        };
        assert!(matches!(asked.looks(), [crate::Look::Tied(_)]), "{asked:?}");
    }
}

#[test]
fn a_snapshot_adds_up_what_every_shard_counts() {
    let count = |count| Reply::AsOf(vec![crate::Sight::Count(count)]);
    let label = Some(lara_graph::NodeLabel::new(3));
    let counting = |vgps: std::ops::RangeInclusive<u32>| {
        let [first, last] = [*vgps.start(), *vgps.end()].map(oleaph_graph::Vgp::new);
        let roster = oleaph_graph::Roster::new(label, first..=last, oleaph_graph::Roster::MOST);
        let looks = vec![crate::Look::Count(roster)];
        Call::AsOf(crate::AsOf::new(Deadline::from_millis(100), looks))
    };
    let shards = Scripted {
        second: Some(HALF),
        // The second shard's partitions moved.
        ..Scripted::new([
            count(70_000),
            Reply::Misrouted(shard()),
            count(5),
            count(7),
            count(8),
        ])
    };
    let snapshot = crate::Snapshot::now(&shards, SpaceId::DEFAULT);
    let counted = snapshot.count(label).now_or_never().expect("ready");
    assert_eq!(counted.ok(), Some(70_005));
    let [low, high] = [counting(0..=4), counting(5..=oleaph_graph::Vgp::LAST.get())];
    assert_eq!(*shards.calls.lock(), [low, high.clone(), high]);
    assert_eq!(shards.pauses.lock().len(), 1, "after a pause");
    let moment = crate::Moment::now(&shards, SpaceId::DEFAULT);
    let later = oleaph_gql::Graph::count(&moment, label).now_or_never();
    assert_eq!(later.expect("ready").ok(), Some(15), "nor lists any");
    let wrong = Scripted::new([Reply::AsOf(vec![crate::Sight::Vertices(Vec::new())])]);
    let unfit = crate::Snapshot::now(&wrong, SpaceId::DEFAULT);
    let refused = unfit.count(None).now_or_never().expect("ready");
    assert!(matches!(refused, Err(Error::Failed(_))), "{refused:?}");
}

#[test]
fn a_snapshot_reads_values_in_the_order_asked_for() {
    let values = |values: &[&str]| {
        let sight = |value: &&str| crate::Sight::Value(Some((*value).into()));
        Reply::AsOf(values.iter().map(sight).collect())
    };
    let shards = Scripted {
        second: Some(b"m"),
        ..Scripted::new([values(&["1", "3"]), values(&["2"])])
    };
    let snapshot = crate::Snapshot::now(&shards, SpaceId::DEFAULT);
    let keys = ["a", "x", "b"].map(|key| key.as_bytes().to_vec());
    let found = snapshot.values(keys).now_or_never().expect("ready");
    let wanted = ["1", "2", "3"].map(|value| Some(value.as_bytes().to_vec()));
    assert_eq!(found.ok(), Some(wanted.to_vec()));
}

#[test]
fn a_query_that_was_outrun_runs_again_so_often() {
    let shards = Scripted::new([]);
    let mut tries = crate::Tries::default();
    let mut again = |unmade| {
        let again = tries.again(&shards, unmade).now_or_never();
        again.expect("ready")
    };
    let failed = again(crate::Unmade::Failed(Error::Uncertain));
    assert_eq!(
        failed,
        Err(crate::Unmade::Failed(Error::Uncertain)),
        "at once"
    );
    let taken = || crate::Unmade::Taken(oleaph_gql::Doubled::at(Vec::new()));
    assert_eq!(again(taken()), Err(taken()), "at once");
    for _ in 1..TRIES {
        assert_eq!(again(crate::Unmade::Outrun(Error::Contended)), Ok(()));
    }
    let last = again(crate::Unmade::Outrun(Error::Contended));
    assert_eq!(last, Err(crate::Unmade::Outrun(Error::Contended)));
    assert_eq!(shards.pauses.lock().len(), TRIES - 1, "after a pause each");
}

#[test]
fn what_a_query_has_told_is_sent_though_it_changes_nothing() {
    let shards = Scripted::default();
    let (none, tries) = (oleaph_gql::Changes::default(), crate::Tries::default());
    let basis = crate::Basis::now(&shards, SpaceId::DEFAULT);
    let silent = basis.commit(&none, &tries).now_or_never().expect("ready");
    assert_eq!(silent, Ok(BTreeMap::new()));
    let insisted = basis.insist(&none, crate::Tries::default());
    assert_eq!(insisted.now_or_never().expect("ready"), Ok(()));
    assert_eq!(*shards.calls.lock(), [], "there is nothing to make");
    let notice = oleaph_gql::Notice::new("a".to_owned(), "x".to_owned());
    let bulletin = oleaph_gql::Bulletin::new(7, vec![notice.unwrap()]).unwrap();
    basis.tell(&bulletin).unwrap();
    let told = basis.commit(&none, &tries).now_or_never().expect("ready");
    assert!(told.is_err(), "no shard answers: {told:?}");
    assert!(!shards.calls.lock().is_empty());
}
