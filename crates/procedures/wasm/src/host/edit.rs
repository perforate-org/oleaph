//! What an engine changes of the graph and beside it.
//!
//! The engine only says what a query writes. What there is now of that, the
//! numbers of new nodes and edges, and what indexes make of it, the host
//! finds itself: whatever an app does, no index misses a record, and no value
//! that only one may have is another's too.

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

use futures_util::FutureExt as _;
use lara_graph::NodeLabel;
use oleaph_gql::{
    BadName, Broken, Carrying, Catalog, Changes, Distance, Fault, Graph, Indexed, Listing, Mark,
    Name, Named, Newcomers, Numbers, Outline, Page, Paged, RecordOf, Resume, Sequence, Settled,
    Stretch, Unkept,
};
use oleaph_graph::{Answer, Applied, Ask, Change, Found, GlobalVertexId, GraphRead, Incident};
use oleaph_storage::{Abort, Access, Call, Calling, Unread, group, integer};

use crate::host::oleaph::db::engine;
use crate::host::oleaph::db::graph::Refusal;
use crate::host::reach::{MOST_READ, Served};

/// How often numbers are drawn for new edges until none of them is another's:
/// there are so many that the second time is one for a caller who tries.
const DRAWS: u8 = 8;

/// What an engine's draws are derived for.
const DRAWN: &str = "oleaph 2026-12 draws of an engine";

/// Why a read or a change was not served: the call cannot go on, or it is told
/// of a refusal.
#[derive(Debug, thiserror::Error)]
enum Unserved {
    #[error(transparent)]
    Unread(#[from] Unread),
    #[error("refused: {0:?}")]
    Refused(Refusal),
}

impl From<Refusal> for Unserved {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

/// `served`, as a host call answers it.
fn told<T>(served: Result<T, Unserved>) -> Served<T> {
    match served {
        Ok(served) => Ok(Ok(served)),
        Err(Unserved::Refused(refusal)) => Ok(Err(refusal)),
        Err(Unserved::Unread(unread)) => Err(unread),
    }
}

/// Gives each of `names` a number.
pub(super) fn learn(
    session: &mut Calling<'_, '_>,
    call: &Call,
    names: Vec<engine::Named>,
) -> Served<()> {
    told(writes(call).and_then(|()| {
        let wanted = names.into_iter().map(named).collect::<Result<Vec<_>, _>>();
        let wanted = wanted.map_err(|_misnamed| Refusal::Declined)?;
        let known = catalog(session)?;
        let next = known.learn(&wanted).map_err(|_unnamed| Refusal::Declined)?;
        if next != known {
            let next = next.encode().map_err(|_too_large| Refusal::Full)?;
            session.write_beside([(group::catalog(), Some(next))])?;
        }
        Ok(())
    }))
}

/// The sequence that is told from all others by `name`, the key that it is
/// kept under, and what is kept there.
fn counted(
    session: &mut Calling<'_, '_>,
    name: &[u8],
) -> Result<(Sequence, Vec<u8>, i64), Unserved> {
    let sequence = catalog(session)?.sequence_told(name);
    let sequence = sequence.ok_or(Refusal::Missing)?;
    let key = group::numbers(name);
    let held = session.read_beside(std::slice::from_ref(&key))?;
    let kept = match held.into_iter().flatten().next() {
        Some(kept) => integer(&kept).ok_or(Refusal::Declined)?,
        None => 0,
    };
    Ok((sequence, key, kept))
}

/// Takes the next `count` numbers of `sequence`: the last of them.
pub(super) fn numbers(
    session: &mut Calling<'_, '_>,
    call: &Call,
    (sequence, count): (&[u8], u32),
) -> Served<i64> {
    told(writes(call).and_then(|()| {
        let (sequence, key, kept) = counted(session, sequence)?;
        let count = usize::try_from(count).map_err(|_too_many| Refusal::Crowded)?;
        let next = sequence.after(kept, count).ok_or(Refusal::Full)?;
        session.write_beside([(key, Some(next.to_string().into_bytes()))])?;
        let last = sequence.given(next, 1).pop();
        Ok(last.ok_or(Refusal::Declined)?)
    }))
}

/// Has `sequence` go on from `number`, as `resume` says.
pub(super) fn resume(
    session: &mut Calling<'_, '_>,
    call: &Call,
    (sequence, number, resume): (&[u8], i64, Resume),
) -> Served<()> {
    told(writes(call).and_then(|()| {
        let (sequence, key, _) = counted(session, sequence)?;
        if !sequence.admits(number) {
            return Err(Refusal::Full.into());
        }
        let kept = sequence.kept(number, resume);
        session.write_beside([(key, Some(kept.to_string().into_bytes()))])?;
        Ok(())
    }))
}

/// What the call draws after `draw` others.
pub(super) fn draw(session: &Calling<'_, '_>, call: &Call, draw: u64) -> Result<[u8; 32], Refusal> {
    let drawn = call.draws(session.now());
    let drawn = drawn.map_err(|_too_large| Refusal::Declined)?;
    let mut hasher = blake3::Hasher::new_derive_key(DRAWN);
    let _so_far = hasher.update(drawn.bytes()).update(&draw.to_le_bytes());
    Ok(hasher.finalize().into())
}

/// Makes the changes of `outline`, before which the call drew `draws` times:
/// the nodes they add.
pub(super) fn change(
    session: &mut Calling<'_, '_>,
    call: &Call,
    (outline, draws): (&Outline, u64),
) -> Served<Vec<u64>> {
    told(writes(call).and_then(|()| {
        let changes = changes(session, outline)?;
        let unplaced = Numbers::new();
        let carrying = carrying(session, &changes)?;
        let seed = seed(session, call, (&changes, carrying, draws))?;
        // What is of another value now is so still when the nodes are there.
        let foreseen = Settled::new(&changes, (&unplaced, carrying), &seed).indexed();
        let (held, newest) = held(session, &foreseen)?;
        match foreseen.writes(&held, newest) {
            Ok(_entries) => {}
            Err(Unkept::Taken(_)) => return Err(Refusal::Taken.into()),
            Err(_outdated) => return Err(session.stop(Abort::Redrawn).into()),
        }
        let numbers = place(session, &changes)?;
        let settled = Settled::new(&changes, (&numbers, carrying), &seed);
        settle(session, &settled)?;
        let placed = changes.added.iter();
        let placed = placed.filter_map(|added| numbers.get(&added.vertex));
        Ok(placed.map(|vertex| vertex.to_bits()).collect())
    }))
}

/// Whether `call` may write.
fn writes(call: &Call) -> Result<(), Unserved> {
    if call.access() == Access::Write {
        Ok(())
    } else {
        Err(Refusal::ReadOnly.into())
    }
}

/// The name an engine gives.
fn named(named: engine::Named) -> Result<Named, BadName> {
    Ok(match named {
        engine::Named::NodeLabel(name) => Named::NodeLabel(Name::new(&name)?),
        engine::Named::EdgeLabel(name) => Named::EdgeLabel(Name::new(&name)?),
        engine::Named::Property(name) => Named::Property(Name::new(&name)?),
    })
}

/// The names and the indexes of the graph.
fn catalog(session: &mut Calling<'_, '_>) -> Result<Catalog, Unserved> {
    let held = session.read_beside(&[group::catalog()])?.pop().flatten();
    let catalog = held.map(|bytes| Catalog::decode(&bytes)).transpose();
    let catalog = catalog.map_err(|_malformed| Refusal::Declined)?;
    Ok(catalog.unwrap_or_default())
}

/// What the keys that `indexed` has in doubt hold, and the mark of the newest
/// catalog where that matters.
fn held(
    session: &mut Calling<'_, '_>,
    indexed: &Indexed,
) -> Result<(oleaph_gql::Held, Option<Mark>), Unserved> {
    let keys = indexed.doubted();
    let held = session.read_beside(&keys)?;
    let held = keys.into_iter().zip(held).collect();
    let newest = if indexed.opens(&held) {
        let mark = session
            .read_beside(&[group::newest_mark()])?
            .pop()
            .flatten();
        Some(Mark::decode(mark.as_deref()).map_err(|_malformed| Refusal::Declined)?)
    } else {
        None
    };
    Ok((held, newest))
}

/// What `outline` comes to where the graph is as it is now.
fn changes(session: &mut Calling<'_, '_>, outline: &Outline) -> Result<Changes, Unserved> {
    let catalog = catalog(session)?;
    let beside = Beside(Mutex::new(session));
    let changes = outline.changes(&beside, &catalog).now_or_never();
    // Nothing there waits.
    let changes = changes.ok_or(Refusal::Declined)?;
    changes.map_err(|broken| {
        if let Broken::Unread(unserved) = broken {
            unserved
        } else if matches!(broken, Broken::Fault(Fault::Unlaid)) {
            session.stop(Abort::Redrawn).into()
        } else if matches!(broken, Broken::Fault(Fault::Taken(_))) {
            Refusal::Taken.into()
        } else if matches!(broken, Broken::Fault(Fault::Gone)) {
            Refusal::Missing.into()
        } else {
            Refusal::Declined.into()
        }
    })
}

/// What the new edges of `changes` are to carry, so that the graph has no two
/// alike that carry their properties.
fn carrying(session: &mut Calling<'_, '_>, changes: &Changes) -> Result<Carrying, Unserved> {
    let nothing = Numbers::new();
    let packed = Settled::new(changes, (&nothing, Carrying::Properties), &[]);
    let packed: Vec<_> = packed.packed().collect();
    let between: BTreeSet<_> = packed.iter().map(|(ends, _)| *ends).collect();
    if between.is_empty() {
        return Ok(Carrying::Properties);
    }
    let between = Vec::from_iter(between);
    let reads: Vec<_> = between.iter().copied().map(GraphRead::Between).collect();
    let found = session.read_graph_within(&reads, MOST_READ)?;
    let found = found.ok_or(Refusal::Crowded)?.into_iter();
    let mut there = Vec::new();
    for (ends, finding) in between.into_iter().zip(found) {
        // The changes themselves find a vertex that is gone.
        if let Ok(Found::Between(values)) = finding {
            let values = values.into_iter().flatten();
            there.extend(values.map(|value| (ends, value)));
        }
    }
    let is_there = packed.iter().any(|edge| there.contains(edge));
    Ok(if is_there {
        Carrying::Number
    } else {
        Carrying::Properties
    })
}

/// What draws numbers for the edges of `changes` that no other edge of their
/// nodes has.
fn seed(
    session: &mut Calling<'_, '_>,
    call: &Call,
    (changes, carrying, draws): (&Changes, Carrying, u64),
) -> Result<Vec<u8>, Unserved> {
    let seed = draw(session, call, draws)?.to_vec();
    let nothing = Numbers::new();
    for again in 0..DRAWS {
        let seed = [seed.as_slice(), &[again]].concat();
        let edges = Settled::new(changes, (&nothing, carrying), &seed).numbered();
        let records: Vec<_> = edges.iter().map(RecordOf::key).collect();
        if session.read_beside(&records)?.iter().all(Option::is_none) {
            return Ok(seed);
        }
    }
    Err(Refusal::Declined.into())
}

/// Adds the nodes of `changes`: their numbers. Once there is one, the call
/// goes on with all that belongs to it or not at all.
fn place(session: &mut Calling<'_, '_>, changes: &Changes) -> Result<Numbers, Unserved> {
    let newcomers = Newcomers::of(changes);
    let mut numbers = Numbers::new();
    for added in &changes.added {
        let near: Vec<_> = newcomers.near(added.vertex, &numbers).collect();
        let place = session.place(&near)?;
        let labels = added.labels.clone();
        let made = make(session, Change::PlaceNode { place, labels })?;
        let Applied::Added(vertex) = made else {
            return Err(session.stop(Abort::Redrawn).into());
        };
        let _none = numbers.insert(added.vertex, vertex);
    }
    Ok(numbers)
}

/// Makes the rest of what `settled` does to the graph, and what it does
/// beside it.
fn settle(session: &mut Calling<'_, '_>, settled: &Settled<'_>) -> Result<(), Unserved> {
    let Some(changes) = settled.graph() else {
        return Err(session.stop(Abort::Redrawn).into());
    };
    // Asked at once: a call across shards waits for them once.
    let removed = changes.iter().filter_map(|change| {
        let Change::RemoveNode(vertex) = change else {
            return None;
        };
        Some(Incident::removing(*vertex).read())
    });
    let _known = session.read_graph_each(&removed.collect::<Vec<_>>())?;
    for change in changes {
        let _applied = make(session, change)?;
    }
    let indexed = settled.indexed();
    let (held, newest) = held(session, &indexed)?;
    let Ok(entries) = indexed.writes(&held, newest) else {
        return Err(session.stop(Abort::Redrawn).into());
    };
    let records = settled.records().into_iter();
    let records = records.map(|(of, record)| (of.key(), record));
    Ok(session.write_beside(records.chain(entries))?)
}

/// Makes `change`, one of several that are made together or not at all: the
/// call comes to nothing when the graph refuses it.
fn make(session: &mut Calling<'_, '_>, change: Change) -> Result<Applied, Unserved> {
    match session.change_graph(change)? {
        Answer::Applied(applied) => Ok(applied),
        Answer::Refused(refusal) => Err(session.stop(Abort::Graph(refusal)).into()),
        _ => Err(session.stop(Abort::Ungraphed).into()),
    }
}

/// The graph and what lies beside it, as the call left them so far.
struct Beside<'call, 'session, 'held>(Mutex<&'call mut Calling<'session, 'held>>);

impl Beside<'_, '_, '_> {
    /// What `read` finds on the session.
    fn on<T>(
        &self,
        read: impl FnOnce(&mut Calling<'_, '_>) -> Result<T, Unread>,
    ) -> Result<T, Unserved> {
        let mut session = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(read(&mut session)?)
    }
}

impl Graph for Beside<'_, '_, '_> {
    type Error = Unserved;

    const DISTANCE: Distance = Distance::Near;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, oleaph_graph::Refusal>>, Unserved> {
        let reads: Vec<_> = asks.iter().map(|ask| ask.read()).collect();
        let found = self.on(|session| session.read_graph_within(&reads, MOST_READ))?;
        let found = found.ok_or(Refusal::Crowded)?.into_iter();
        let told = found.map(|finding| match finding {
            Ok(one) => {
                let one = A::found(one).ok_or(Refusal::Declined)?;
                Ok(Ok(one))
            }
            Err(refusal) => Ok(Err(refusal)),
        });
        told.collect()
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Unserved> {
        let keys: Vec<_> = records.iter().map(RecordOf::key).collect();
        self.on(|session| session.read_beside(&keys))
    }

    /// None: what a query writes names each.
    async fn vertices(&self, _label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Unserved> {
        Err(Refusal::Declined.into())
    }

    /// None, likewise.
    async fn listing(&self, _stretches: &[Stretch]) -> Result<Listing, Unserved> {
        Err(Refusal::Declined.into())
    }

    /// The marks alone: nothing is looked up for changes that are told.
    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Unserved> {
        if !pages.iter().all(|page| page.most == 0) {
            return Err(Refusal::Declined.into());
        }
        let keys: Vec<_> = pages.iter().map(|page| Mark::key(page.partition)).collect();
        let marks = self.on(|session| session.read_beside(&keys))?.into_iter();
        let marks = marks.map(|mark| {
            let mark = Mark::decode(mark.as_deref()).map_err(|_malformed| Refusal::Declined)?;
            Ok(Paged {
                mark,
                entries: Vec::new(),
            })
        });
        marks.collect()
    }
}
