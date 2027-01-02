//! Changes of a graph held in memory.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::FutureExt as _;
use lara_graph::{NodeId, NodeLabel};
use oleaph_data::Value as _;
use oleaph_gql::{
    Allowed, Answer, Answered, Broken, Carrying, Changes, Draft, Edit, Fault, Linked, Mark, Named,
    Outline, Parsed, RecordOf, Refused, Settled, Text, Unfit, Unkept, Unlinked, Unplaced, Value,
    Writer, Written,
};
use oleaph_graph::{
    Applied, Ask as _, Change, EdgeIntent, EdgeIntents, Ends, GlobalVertexId, GraphRead, Incident,
    Partitions, SharedMemory, Vgp,
};

use super::{Failed, Held, PARTITIONS};

impl Clone for Held {
    fn clone(&self) -> Self {
        Self {
            partitions: self.partitions.clone(),
            records: self.records.clone(),
            edits: self.edits,
            nodes: self.nodes.clone(),
            catalog: self.catalog.clone(),
            entries: self.entries.clone(),
            trips: AtomicUsize::new(self.trips()),
            spreads: AtomicUsize::new(self.spreads()),
            sent: AtomicUsize::new(self.sent()),
            turns: self.turns,
            fetched: AtomicUsize::new(self.fetched()),
            largest: AtomicUsize::new(self.largest()),
            mark: self.mark,
            looks: AtomicUsize::new(self.looks()),
            found: AtomicUsize::new(self.looked_at()),
            scans: AtomicUsize::new(self.scans()),
            draws: AtomicUsize::new(self.draws.load(Ordering::Relaxed)),
            refusal: self.refusal,
            unbuilt: self.unbuilt.clone(),
            best: AtomicUsize::new(0),
            these: AtomicUsize::new(0),
            told_apart: AtomicUsize::new(0),
            sides: AtomicUsize::new(self.sides()),
            ends: AtomicUsize::new(self.ends()),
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
    let (made, claims) = made(held, texts, parameters)?;
    let done = done(held, made);
    foretold(&done, &claims);
    done
}

/// As [`edit`], as someone who may do what is `allowed`. The names are those
/// that are there.
pub(super) fn edit_as(
    held: &mut Held,
    allowed: &Allowed,
    texts: &[Text],
    parameters: &BTreeMap<String, Value>,
) -> Result<(Vec<Answer>, Changes), Failed> {
    let writer = writer(held, allowed, texts, parameters)?;
    let made = made_as(held, &writer, texts, parameters)?;
    done(held, made)
}

/// As [`edit_as`], for one who left out what they do not see.
pub(super) fn edit_openly(
    held: &mut Held,
    allowed: &Allowed,
    texts: &[Text],
) -> Result<(Vec<Answer>, Changes), Failed> {
    let none = BTreeMap::new();
    let writer = writer(held, allowed, texts, &none)?.openly();
    let made = made_as(held, &writer, texts, &none)?;
    done(held, made)
}

/// What the edits `texts` answer, but for where new vertices are, and change.
type Made = (Vec<Unplaced>, Changes);

fn answer(answered: Answered<Unplaced>) -> Result<Unplaced, Failed> {
    match answered {
        Answered::Named(answer) => Ok(answer),
        Answered::Numbered(_) => Err(Failed::Nameless),
    }
}

/// Whoever may do what is `allowed`, knowing the names in `texts` that they may
/// write by.
fn writer(
    held: &mut Held,
    allowed: &Allowed,
    texts: &[Text],
    parameters: &BTreeMap<String, Value>,
) -> Result<Writer, Failed> {
    let mut heard = Vec::new();
    for text in texts {
        let writer = Writer::new(allowed, &held.catalog, &heard);
        let edit = Edit::new(&Parsed::of(text)?, writer.catalog(), parameters);
        if let Err(Unfit::Refused(Refused::Unlearned(names))) = edit
            && names.iter().all(|named| allowed.names(named))
        {
            learn(held, &names);
            heard.extend(names);
        }
    }
    Ok(Writer::new(allowed, &held.catalog, &heard))
}

fn made_as(
    held: &Held,
    writer: &Writer,
    texts: &[Text],
    parameters: &BTreeMap<String, Value>,
) -> Result<Made, Failed> {
    let mut draft = Draft::of(held, &held.catalog);
    let mut answers = Vec::new();
    for text in texts {
        let edit = Edit::new(&Parsed::of(text)?, writer.catalog(), parameters);
        let edit = edit.map_err(|unfit| match (&unfit, writer.unnamed()) {
            (Unfit::Refused(Refused::Unlearned(_)), Some(fault)) => Broken::Fault(fault).into(),
            _ => Failed::from(unfit),
        })?;
        let ran = now(writer.run((&edit, parameters), draft))?;
        let (answered, after) = ran.into_parts();
        answers.push(answer(answered)?);
        draft = after;
    }
    let changes = now(draft.conclude()).map_err(|broken| writer.heard(broken))?;
    Ok((answers, changes))
}

fn made(
    held: &mut Held,
    texts: &[Text],
    parameters: &BTreeMap<String, Value>,
) -> Result<(Made, Result<(), Fault>), Failed> {
    let mut edits = Vec::new();
    for text in texts {
        let parsed = Parsed::of(text)?;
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
    let mut answers = Vec::new();
    let mut claims = Ok(());
    for edit in &edits {
        let mut edited = now(draft.run(edit))?;
        answers.push(answer(now(edited.answer(&held.catalog))?)?);
        let mut written = edited.into_draft().into_written();
        claims = claims.and_then(|()| claim(held, &mut written));
        draft = Draft::resumed(&*held, written);
    }
    let changes = now(draft.conclude()).map_err(Failed::from);
    foretold(&changes, &claims);
    Ok(((answers, changes?), claims))
}

/// Checks that what `ended` for want of a value that something else has was told
/// of by the `claims` before.
fn foretold<T>(ended: &Result<T, Failed>, claims: &Result<(), Fault>) {
    let is_taken = matches!(
        ended,
        Err(Failed::Unkept(Unkept::Taken(_)) | Failed::Broken(Broken::Fault(Fault::Taken(_))))
    );
    assert!(!is_taken || claims.is_err(), "it was not told of before");
}

/// Nothing, if what was `written` came to have nothing that only one may and
/// that something else has.
fn claim(held: &Held, written: &mut Written) -> Result<(), Fault> {
    let claimed = written.claim()?;
    let keys = claimed.keys();
    let there: Vec<_> = keys
        .iter()
        .map(|key| held.entries.get(key).cloned())
        .collect();
    written.grant(&claimed, &there)
}

/// Has the graph be as what was `made` leaves it.
fn done(held: &mut Held, (answers, changes): Made) -> Result<(Vec<Answer>, Changes), Failed> {
    agrees(held, &changes);
    let (after, placed, kept) = changed(held, &changes);
    kept?;
    let answers = answers.into_iter().map(|answer| answer.placed(&placed));
    let answers = answers.collect();
    *held = after;
    Ok((answers, changes))
}

/// Checks that a shard makes the same of what a program tells it of
/// `changes`.
fn agrees(held: &Held, changes: &Changes) {
    // What this reads is not the edits'.
    let retold = retold(&held.clone(), changes);
    assert_eq!(in_turn(&retold), in_turn(changes), "told of another way");
}

/// What a shard makes of what a program tells it of `changes`.
fn retold(held: &Held, changes: &Changes) -> Changes {
    let mut told = Vec::new();
    Outline::of(changes).encode(&mut told).unwrap();
    let outline = Outline::decode(&told).unwrap();
    now(outline.changes(held, &held.catalog)).unwrap()
}

/// `changes`, the vertices they add numbered in turn, though some that they
/// added were taken away again, and the edges they add and take away in
/// order: one that gets its first properties is taken away before others.
fn in_turn(changes: &Changes) -> Changes {
    let first = GlobalVertexId::new(Vgp::NOWHERE, NodeId::new(0));
    let numbers = (0..).map(|nth| GlobalVertexId::new(first.vgp(), NodeId::new(nth)));
    let vertices = changes.added.iter().map(|added| added.vertex);
    let numbers: Placed = vertices.zip(numbers).collect();
    let numbered = |vertex| numbers.get(&vertex).copied().unwrap_or(vertex);
    let mut changes = changes.clone();
    for added in &mut changes.added {
        added.vertex = numbered(added.vertex);
    }
    for moved in &mut changes.moved {
        moved.vertex = numbered(moved.vertex);
    }
    for linked in &mut changes.linked {
        let ends = linked.ends;
        linked.ends = Ends::new(numbered(ends.from()), ends.label(), numbered(ends.to()));
    }
    let added = |linked: &Linked| (linked.ends, linked.record.to_bytes(), linked.valued);
    changes.linked.sort_by_key(added);
    let number = |unlinked: &Unlinked| unlinked.edge.numbered().map(|edge| edge.number);
    let gone = |unlinked: &Unlinked| (unlinked.edge.ends(), number(unlinked));
    changes.unlinked.sort_by_key(gone);
    changes
}

pub(super) fn learn(held: &mut Held, names: &[Named]) {
    held.catalog = held.catalog.learn(names).unwrap();
}

/// The graph after `changes`, made as a shard makes them, and whether
/// each index can have what they give it.
pub(super) fn changed(held: &Held, changes: &Changes) -> (Held, Placed, Result<(), Unkept>) {
    let mut after = held.clone();
    let mut across = after.partitions.clone();
    let mut placed = Placed::new();
    for (added, vgp) in changes.added.iter().zip(PARTITIONS.iter().cycle()) {
        let labels = added.labels.clone();
        let vertex = add(&mut after.partitions, *vgp, labels);
        assert_eq!(add(&mut across, *vgp, Vec::new()), vertex, "numbered alike");
        let _none = placed.insert(added.vertex, vertex);
    }
    after.edits += 1;
    let seed = after.edits.to_le_bytes();
    let carrying = carrying(held, &Settled::new(changes, (&placed, PACKED), &seed));
    let settled = Settled::new(changes, (&placed, carrying), &seed);
    let made = settled.graph().unwrap();
    let unplaced = Placed::new();
    let unplaced = Settled::new(changes, (&unplaced, carrying), &seed);
    doubts_new_numbers(held, &unplaced, &made);
    for revised in &changes.revised {
        // One left without properties keeps its number, but no record.
        let from = &revised.record.from;
        let before = (!from.is_empty()).then(|| from.to_bytes());
        let kept = after.records.get(&revised.place());
        assert_eq!(kept, before.as_ref(), "it says what was");
    }
    for vertex in &changes.removed {
        let of_it = |ends: Ends| [ends.from(), ends.to()].contains(vertex);
        let named = changes
            .unlinked
            .iter()
            .filter(|unlinked| of_it(unlinked.edge.ends()));
        let there = held
            .partitions
            .read(&Incident::new(*vertex, u32::MAX).read());
        let there = Incident::found(there.unwrap()).unwrap();
        assert_eq!(named.count(), there.len(), "it names every edge that goes");
    }
    for change in &made {
        let _applied = after.partitions.apply(change).unwrap();
    }
    for (record, kept) in settled.records() {
        let _before = match kept {
            Some(kept) => after.records.insert(record, kept),
            None => after.records.remove(&record),
        };
    }
    let indexed = settled.indexed();
    let doubted = indexed.doubted().into_iter();
    let doubted = doubted.map(|key| (key.clone(), after.entries.get(&key).cloned()));
    let marks: Vec<_> = PARTITIONS.map(|vgp| Mark::key(Vgp::new(vgp))).into();
    let writes = indexed.writes(&doubted.collect(), Some(changes.mark));
    let kept = writes.as_ref().map(|_| ()).map_err(Clone::clone);
    for (key, value) in writes.unwrap_or_default() {
        let _before = match value {
            _ if marks.contains(&key) => None,
            Some(value) => after.entries.insert(key, value),
            None => after.entries.remove(&key),
        };
    }
    after.nodes.extend(placed.values());
    after
        .nodes
        .retain(|vertex| !changes.removed.contains(vertex));
    carry_out(&mut across, &settled.intents().unwrap(), &placed);
    for vertex in &after.nodes {
        let [here, there] = [&after.partitions, &across].map(|of| around(of, *vertex));
        assert_eq!(here, there, "alike across shards");
    }
    (after, placed, kept)
}

/// Adds a node with `labels` to the partition `vgp`.
fn add(
    partitions: &mut Partitions<SharedMemory>,
    vgp: u32,
    labels: Vec<NodeLabel>,
) -> GlobalVertexId {
    let vgp = Vgp::new(vgp);
    let added = partitions.apply(&Change::AddNode { vgp, labels });
    let Applied::Added(vertex) = added.unwrap() else {
        panic!("a node is added")
    };
    vertex
}

/// What new edges carry whose properties would be with them.
const PACKED: Carrying = Carrying::Properties;

/// What the new edges of `packed` are to carry, for `held` to have no two alike
/// that carry their properties.
fn carrying(held: &Held, packed: &Settled<'_>) -> Carrying {
    let is_there = packed.packed().any(|(ends, value)| {
        let alone = EdgeIntent::link_with_value(ends, value).alone();
        match held.partitions.check(&alone) {
            Ok(()) => false,
            Err(oleaph_graph::Error::Present) => true,
            Err(other) => panic!("{other}"),
        }
    });
    if is_there { Carrying::Number } else { PACKED }
}

/// Checks that whoever makes the changes `made` looks for another edge under
/// each number they give one of a vertex of `held`: `unplaced` are the same
/// before the new vertices have their numbers.
fn doubts_new_numbers(held: &Held, unplaced: &Settled<'_>, made: &[Change]) {
    let given = made.iter().filter_map(|change| {
        let Change::AddEdgeWithValue { ends, value } = change else {
            return None;
        };
        // The others carry their properties.
        if ends.label().id() & 3 != 1 {
            return None;
        }
        let from = ends.from();
        let given = held.nodes.contains(&from);
        given.then(|| RecordOf::edge(*ends, value.read().unwrap()))
    });
    let given: Vec<_> = given.collect();
    assert_eq!(unplaced.numbered(), given, "of old vertices alone");
}

/// Does to `partitions` what the shards of a transaction do for `intents`, by
/// which the vertices `placed` are there.
fn carry_out(partitions: &mut Partitions<SharedMemory>, intents: &EdgeIntents, placed: &Placed) {
    let additions: BTreeSet<_> = intents.additions().collect();
    let placed: BTreeSet<_> = placed.values().copied().collect();
    assert_eq!(additions, placed, "each new vertex, once");
    for change in intents.owned() {
        let _applied = partitions.apply(change).unwrap();
    }
    for edge in intents.iter() {
        let _effect = partitions.carry_out(edge).unwrap();
    }
    for removal in intents.removals() {
        let _effect = partitions.remove(removal).unwrap();
    }
}

/// The labels of `vertex`, and its properties and the edges at it.
fn around(
    partitions: &Partitions<SharedMemory>,
    vertex: GlobalVertexId,
) -> (Vec<NodeLabel>, Vec<String>) {
    let edges = partitions.read(&Incident::new(vertex, u32::MAX).read());
    let edges = Incident::found(edges.unwrap()).unwrap();
    let mut edges: Vec<_> = edges.iter().map(|edge| format!("{edge:?}")).collect();
    let properties = partitions.read(&GraphRead::Properties(vertex)).unwrap();
    edges.push(format!("{properties:?}"));
    edges.sort_unstable();
    (partitions.node_labels(vertex).unwrap(), edges)
}

/// What `work` comes to, which waits for nothing.
pub(super) fn now<T>(work: impl Future<Output = T>) -> T {
    work.now_or_never().unwrap()
}
