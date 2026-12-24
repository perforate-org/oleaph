//! Changes of a graph held in memory.

use std::collections::BTreeMap;
use std::sync::atomic::AtomicUsize;

use futures_util::FutureExt as _;
use oleaph_data::Value as _;
use oleaph_gql::{
    Answer, Answered, Changes, Draft, Edit, Named, Numbered, Parsed, Place, RecordOf, Refused,
    Text, Unfit, Value,
};
use oleaph_graph::{
    Applied, Ask as _, Change, EdgeIntent, EdgeValue, Ends, GlobalVertexId, Incident, Vgp,
};

use super::{Failed, Held, PARTITIONS};

impl Clone for Held {
    fn clone(&self) -> Self {
        Self {
            partitions: self.partitions.clone(),
            records: self.records.clone(),
            last: self.last,
            nodes: self.nodes.clone(),
            catalog: self.catalog.clone(),
            entries: self.entries.clone(),
            trips: AtomicUsize::new(self.trips()),
            turns: self.turns,
            fetched: AtomicUsize::new(self.fetched()),
            mark: self.mark,
            looks: AtomicUsize::new(self.looks()),
            scans: AtomicUsize::new(self.scans()),
            refusal: self.refusal,
            sides: AtomicUsize::new(self.sides()),
        }
    }
}

/// Where the new nodes are, by what they went by before.
type Placed = BTreeMap<GlobalVertexId, GlobalVertexId>;

/// Carries out the edits `texts` at once, and says what each answers and what
/// they changed. When one fails, the graph is as it was.
pub(super) fn edit(
    held: &mut Held,
    texts: &[Text],
    parameters: &BTreeMap<String, Value>,
) -> Result<(Vec<Answer>, Changes), Failed> {
    let mut edits = Vec::new();
    for text in texts {
        let parsed = Parsed::of(text.clone())?;
        let edit = match Edit::new(&parsed, &held.catalog, parameters) {
            Err(Unfit::Refused(Refused::Unlearned(names))) => {
                learn(held, &names);
                Edit::new(&parsed, &held.catalog, parameters)
            }
            edit => edit,
        };
        edits.push(edit?);
    }
    let mut draft = Draft::of(&*held, &held.catalog);
    let mut changes = Changes::default();
    let mut answers = Vec::new();
    for edit in &edits {
        let mut edited = now(edit.run(draft))?;
        answers.push(match now(edited.answer(&held.catalog))? {
            Answered::Named(answer) => answer,
            Answered::Numbered(_) => return Err(Failed::Nameless),
        });
        changes = edited.changes()?;
        draft = edited.into_draft();
    }
    let (after, placed) = changed(held, &changes);
    let answers = answers.into_iter().map(|answer| answer.placed(&placed));
    let answers = answers.collect();
    *held = after;
    Ok((answers, changes))
}

pub(super) fn learn(held: &mut Held, names: &[Named]) {
    held.catalog = held.catalog.learn(names).unwrap();
}

/// The graph after `changes`, each made as a shard makes it.
pub(super) fn changed(held: &Held, changes: &Changes) -> (Held, Placed) {
    let mut after = held.clone();
    let partitions = &mut after.partitions;
    let mut placed = Placed::new();
    for (added, vgp) in changes.added.iter().zip(PARTITIONS.iter().cycle()) {
        let add = Change::AddNode {
            vgp: Vgp::new(*vgp),
            labels: added.labels.clone(),
        };
        let Applied::Added(vertex) = partitions.apply(&add).unwrap() else {
            panic!("a node is added")
        };
        let _none = placed.insert(added.vertex, vertex);
    }
    let place = |vertex| placed.get(&vertex).copied().unwrap_or(vertex);
    for unlinked in &changes.unlinked {
        let intent = match unlinked.number {
            Some(number) => {
                let record = RecordOf::edge(unlinked.ends.from(), number);
                let _was = after.records.remove(&record).unwrap();
                EdgeIntent::unlink_with_value(unlinked.ends, carried(number))
            }
            None => EdgeIntent::unlink(unlinked.ends),
        };
        let _effect = partitions.carry_out(&intent).unwrap();
    }
    let mut turned = Vec::new();
    for linked in &changes.linked {
        let ends = linked.ends;
        let ends = Ends::new(place(ends.from()), ends.label(), place(ends.to()));
        let change = if linked.record.is_empty() {
            Change::AddEdge(ends)
        } else {
            after.last += 1;
            let record = RecordOf::edge(ends.from(), after.last);
            let _none = after.records.insert(record, linked.record.to_bytes());
            let edge = Numbered {
                ends,
                number: after.last,
            };
            turned.extend(turns(&[], &linked.gained, |at| at.edge_entry(edge)));
            let value = carried(after.last);
            Change::AddEdgeWithValue { ends, value }
        };
        let _applied = partitions.apply(&change).unwrap();
    }
    for change in labels(changes) {
        let _applied = partitions.apply(&change).unwrap();
    }
    for (vertex, record) in kept(changes) {
        let record_of = RecordOf::vertex(place(vertex));
        let _before = after.records.insert(record_of, record);
    }
    for revised in &changes.revised {
        let record = revised.record.to.to_bytes();
        let before = after.records.insert(revised.place(), record);
        assert_eq!(
            before,
            Some(revised.record.from.to_bytes()),
            "it says what was"
        );
    }
    for vertex in &changes.removed {
        let left = partitions.read(&Incident::new(*vertex, u32::MAX).read());
        let left = Incident::found(left.unwrap()).unwrap();
        assert!(left.is_empty(), "it names every edge that goes: {left:?}");
        let _applied = partitions.apply(&Change::RemoveNode(*vertex)).unwrap();
        let _was = after.records.remove(&RecordOf::vertex(*vertex));
    }
    turned.extend(changes.moved.iter().flat_map(|moved| {
        let vertex = place(moved.vertex);
        turns(&moved.upkeep.lost, &moved.upkeep.gained, move |at| {
            at.entry(vertex)
        })
    }));
    turned.extend(changes.unlinked.iter().flat_map(|unlinked| {
        // One without a number is in none.
        let (ends, number) = (unlinked.ends, unlinked.number.unwrap_or_default());
        turns(&unlinked.lost, &[], move |at| {
            at.edge_entry(Numbered { ends, number })
        })
    }));
    turned.extend(changes.revised.iter().flat_map(|revised| {
        let (edge, upkeep) = (revised.edge, &revised.upkeep);
        turns(&upkeep.lost, &upkeep.gained, move |at| at.edge_entry(edge))
    }));
    turn(&mut after.entries, turned);
    after.nodes.extend(placed.values());
    after
        .nodes
        .retain(|vertex| !changes.removed.contains(vertex));
    (after, placed)
}

/// An entry that comes or goes.
enum Turn {
    Lost(Vec<u8>, Vec<u8>),
    Gained(Vec<u8>, Vec<u8>),
}

/// The entries that go from the places `lost`, and that come to those `gained`.
fn turns(
    lost: &[Place],
    gained: &[Place],
    entry: impl Fn(&Place) -> (Vec<u8>, Vec<u8>),
) -> Vec<Turn> {
    let go = lost.iter().map(&entry);
    let come = gained.iter().map(&entry);
    let go = go.map(|(key, value)| Turn::Lost(key, value));
    go.chain(come.map(|(key, value)| Turn::Gained(key, value)))
        .collect()
}

/// Has `entries` turn, what goes first.
fn turn(entries: &mut BTreeMap<Vec<u8>, Vec<u8>>, turned: Vec<Turn>) {
    let mut come = Vec::new();
    for one in turned {
        match one {
            Turn::Lost(key, value) => assert_eq!(entries.remove(&key), Some(value), "it was there"),
            Turn::Gained(key, value) => come.push((key, value)),
        }
    }
    for (key, value) in come {
        assert_eq!(entries.insert(key, value), None, "none was there");
    }
}

/// What an edge carries that goes by `number`.
fn carried(number: u64) -> EdgeValue {
    EdgeValue::of(&number).unwrap()
}

/// The changes of the labels of old nodes in `changes`.
fn labels(changes: &Changes) -> Vec<Change> {
    let mut all = Vec::new();
    for rewritten in &changes.rewritten {
        let vertex = rewritten.vertex;
        let Some(shift) = &rewritten.labels else {
            continue;
        };
        let given = shift.to.iter().filter(|label| !shift.from.contains(label));
        all.extend(given.map(|label| Change::AddNodeLabel {
            vertex,
            label: *label,
        }));
        let taken = shift.from.iter().filter(|label| !shift.to.contains(label));
        all.extend(taken.map(|label| Change::RemoveNodeLabel {
            vertex,
            label: *label,
        }));
    }
    all
}

/// What the nodes that `changes` writes something beside keep from now on.
fn kept(changes: &Changes) -> Vec<(GlobalVertexId, Vec<u8>)> {
    let added = changes.added.iter();
    let added = added.map(|added| (added.vertex, added.record.to_bytes()));
    let rewritten = changes.rewritten.iter().filter_map(|rewritten| {
        let record = rewritten.record.as_ref()?;
        Some((rewritten.vertex, record.to.to_bytes()))
    });
    added.chain(rewritten).collect()
}

/// What `work` comes to, which waits for nothing.
pub(super) fn now<T>(work: impl Future<Output = T>) -> T {
    work.now_or_never().unwrap()
}
