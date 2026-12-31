//! What meets what a transaction changed.

use std::collections::BTreeSet;

use lara_graph::{Direction, EdgeLabel, NodeId};
use oleaph_consensus::{FastId, GivenUp, Wait};
use oleaph_graph::{
    Change, EdgeIntent, EdgeIntents, Ends, GlobalVertexId, GraphRead, Neighbors, Vgp,
};
use oleaph_shard::SpaceId;
use oleaph_storage::{
    Command, Deadline, Draft, End, KvOp, Members, Quota, Scores, Script, Span, Version, WriteBatch,
};

use super::Changed;
use crate::remote::{AsOf, Ask, Call, Indexing, Place, Ranking, Slicing};

fn vertex(vgp: u32) -> GlobalVertexId {
    GlobalVertexId::new(Vgp::new(vgp), NodeId::new(1))
}

/// The keys of `members` a list or a set keeps its members by.
fn beside(prefix: &[u8]) -> Changed {
    Changed::from_iter([[prefix, b"\0x"].concat()])
}

#[test]
fn a_call_that_reads_or_writes_a_changed_key_meets_it() {
    let (k, other) = (
        Changed::from_iter([b"k".to_vec()]),
        Changed::from_iter([b"l".to_vec()]),
    );
    let span = || Span::new("k", End::Before("l".into())).unwrap();
    let put = || WriteBatch::new().put("k", "1");
    let accept = Call::Accept {
        id: FastId::new(1, 1),
        given_up: GivenUp::default(),
        batch: put(),
        wait: Wait::Applied,
    };
    for call in [
        Call::Latest(vec![b"k".to_vec()], Quota::MOST),
        Call::Await {
            keys: vec![b"k".to_vec()],
            within: std::time::Duration::ZERO,
        },
        Call::LatestRange(span().into()),
        Call::LatestSlice(span(), Slicing::new(Place::Ahead(0), 1)),
        accept,
        Call::Propose(Command::Kv(put())),
        Call::Propose(Command::Script(Script::new().get(b"k"))),
        Call::Propose(Command::Call(
            crate::fixture::call("get", &["x"]).with_shared(vec![b"k".to_vec()]),
        )),
    ] {
        assert!(k.meets_any(&call), "{call:?}");
        assert!(!other.meets_any(&call), "{call:?}");
    }
    for call in [
        Call::Begin,
        Call::Get {
            at: Version::new(1),
            key: b"k".to_vec(),
        },
        Call::Propose(Command::Tick),
    ] {
        assert!(!k.meets_any(&call), "{call:?}");
    }
    let shown = Call::AsOf(AsOf::new(Deadline::from_millis(1), Vec::new()));
    assert!(other.meets_any(&shown), "any lock holds a moment back");
}

#[test]
fn a_read_by_places_meets_a_changed_member() {
    let (scores, list) = (Scores::new("set"), Members::new("list"));
    let [score, item] = [scores.members().head(), list.head()].map(beside);
    let ranking = Call::LatestRanking(Ranking::new(scores, Ask::Rank(b"x".to_vec())));
    let indexing = Call::LatestIndexing(Indexing::new(list, Place::Ahead(0), Place::Behind(0)));
    assert!(score.meets_any(&ranking) && item.meets_any(&indexing));
    assert!(!item.meets_any(&ranking) && !score.meets_any(&indexing));
}

#[test]
fn what_touches_a_changed_partition_meets_it() {
    let label = EdgeLabel::new(1);
    let mut draft = Draft::new(Version::new(1));
    draft.put("k", "1");
    let link = EdgeIntents::from(EdgeIntent::link(Ends::new(vertex(3), label, vertex(4))));
    let mut changed = Changed::default();
    changed.add(&draft.into_part(SpaceId::DEFAULT).changing(link));
    let starts = [3, 4].map(|vgp| oleaph_storage::group::beside(Vgp::new(vgp)).to_vec());
    let keys: BTreeSet<_> = starts.into_iter().chain([b"k".to_vec()]).collect();
    assert_eq!(changed, Changed(keys), "both ends, and the key");
    for (vgp, meets) in [(3, true), (5, false)] {
        let read = Call::LatestGraph(GraphRead::Neighbors(Neighbors::new(
            vertex(vgp),
            label,
            Direction::Outgoing,
        )));
        assert_eq!(changed.meets_any(&read), meets, "{vgp}");
        let add = Change::AddNode {
            vgp: Vgp::new(vgp),
            labels: Vec::new(),
        };
        let add = Call::Propose(Command::Graph(add));
        assert_eq!(changed.meets_any(&add), meets, "{vgp}");
    }
    let call = crate::fixture::call("get", &["x"]);
    assert!(changed.meets_call(&call), "it may read any partition");
    let kept = Changed::from_iter([KvOp::Delete { key: b"q".to_vec() }.key().to_vec()]);
    assert!(!kept.meets_call(&call), "but no key it does not declare");
}
