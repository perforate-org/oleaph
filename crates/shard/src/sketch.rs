//! The graph of a shard as a call that runs there reads and changes it.

use std::ops::RangeInclusive;

use lara_graph::NodeLabel;
use oleaph_graph::{
    Answer, Change, Draft, Drafted, EdgeIntent, EdgeIntents, Finding, GlobalVertexId, GraphRead,
    Opening, Partitions, Past, Place, Roster, Touched, Vgp,
};
use oleaph_storage::group::{holds_partition, holds_partitions, holds_reached, partitions, roster};
use oleaph_storage::{
    Abort, Deadline, Graphing, Keys, KvStateOn, MOST_LISTED, Spans, Unreadable, Version,
};

use crate::reading::Reading;

/// A shard's graph as it is now, and as the changes of one call leave it:
/// the shard's own stays as it is, until it takes them in.
#[derive(Debug)]
pub struct Sketch<'shard> {
    /// The keys the shard holds, which say what partitions are its own.
    keys: &'shard Spans,
    graph: &'shard Partitions,
    draft: Draft<'shard>,
    /// What the call read and changed.
    touched: Touched,
    /// The edges that parts of transactions not decided yet add here.
    promised: Vec<EdgeIntent>,
    /// The version the call runs at, which draws where a vertex goes.
    at: Version,
    /// Where the vertex added last went.
    last: Option<Vgp>,
}

impl<'shard> Sketch<'shard> {
    /// `graph`, of a shard that holds `keys`, for a call that runs at `at`,
    /// where parts not decided yet add `promised`.
    pub(crate) fn new(
        (keys, graph): (&'shard Spans, &'shard Partitions),
        promised: Vec<EdgeIntent>,
        at: Version,
    ) -> Self {
        Self {
            keys,
            graph,
            draft: Draft::over(graph),
            touched: Touched::NONE,
            promised,
            at,
            last: None,
        }
    }

    /// What the call made.
    pub(crate) fn into_drafted(self) -> Drafted {
        self.draft.into_drafted()
    }

    /// One of the partitions the shard holds, drawn by the version the call
    /// runs at: every replica draws the same.
    fn drawn(&self) -> Option<Vgp> {
        let runs = || self.keys.iter().filter_map(|span| partitions(&span));
        let count = |run: &RangeInclusive<Vgp>| {
            let past = run.end().get().saturating_sub(run.start().get());
            past.saturating_add(1)
        };
        // Those of all spans come to no more than there may be.
        let all = runs().fold(0_u32, |all, run| all.saturating_add(count(&run)));
        let mut left = Vgp::drawn(self.at.get()).get().checked_rem(all)?;
        for run in runs() {
            let Some(after) = left.checked_sub(count(&run)) else {
                return Some(Vgp::new(run.start().get().saturating_add(left)));
            };
            left = after;
        }
        None
    }
}

/// Stops a call that reaches for a partition a shard of `keys` does not
/// hold.
fn held(keys: &Spans, mut vgps: impl Iterator<Item = Vgp>) -> Result<(), Abort> {
    if vgps.all(|vgp| holds_partition(keys, vgp)) {
        Ok(())
    } else {
        Err(Abort::Ungraphed)
    }
}

/// The vertices with `label` of every partition, unless a shard of `keys`
/// holds not all of them.
fn every_held(keys: &Spans, label: Option<NodeLabel>) -> Result<Roster, Abort> {
    let every = roster(label);
    if holds_partitions(keys, &every.partitions()) {
        Ok(every)
    } else {
        Err(Abort::Ungraphed)
    }
}

impl Graphing for Sketch<'_> {
    fn read(&mut self, read: &GraphRead) -> Result<Finding, Abort> {
        held(self.keys, core::iter::once(read.vgp()))?;
        Ok(self.draft.read(read, &mut self.touched))
    }

    fn read_each(&mut self, reads: &[GraphRead]) -> Result<Vec<Finding>, Abort> {
        held(self.keys, reads.iter().map(GraphRead::vgp))?;
        Ok(self.draft.read_each(reads, &mut self.touched))
    }

    fn list(&mut self, label: Option<NodeLabel>) -> Result<Option<Vec<GlobalVertexId>>, Abort> {
        let every = every_held(self.keys, label)?;
        every.whole(MOST_LISTED, |roster| {
            Ok(self.draft.list(roster, &mut self.touched))
        })
    }

    fn make(&mut self, change: Change) -> Result<Answer, Abort> {
        held(self.keys, self.draft.vgps_of(&change).into_iter())?;
        let answer = Answer::from(self.draft.make(change, &self.promised, &mut self.touched));
        if let Answer::Applied(oleaph_graph::Applied::Added(vertex)) = answer {
            self.last = Some(vertex.vgp());
        }
        Ok(answer)
    }

    /// Near those of `near` the shard holds, or where the call's last vertex
    /// went, as those one call adds are likely to be joined; the first goes
    /// anywhere.
    fn place(&mut self, near: &[GlobalVertexId]) -> Result<Place, Abort> {
        let drawn = self.drawn().ok_or(Abort::Ungraphed)?;
        let holds = |vgp: Vgp| holds_partition(self.keys, vgp);
        let near = near.iter().map(|vertex| vertex.vgp());
        Ok(Place::among(near.filter(|vgp| holds(*vgp)), drawn, holds)
            .or_else(|| Place::among(self.last, drawn, holds))
            .unwrap_or_else(|| Place::anywhere(drawn, Opening::One, holds)))
    }

    fn touched(&self) -> &Touched {
        &self.touched
    }

    fn takes(&mut self, part: &EdgeIntents) -> Result<(), Abort> {
        if !holds_reached(self.keys, part) {
            return Err(Abort::Ungraphed);
        }
        if !self.graph.bears_out(part) || !self.graph.numbers(part) {
            return Err(Abort::Redrawn);
        }
        let checked = self.graph.check_part(part, &self.promised);
        checked
            .and_then(|()| self.draft.reserve(part))
            .map_err(|error| Abort::Graph(error.into()))
    }

    fn keys(&self) -> Option<&Spans> {
        Some(self.keys)
    }
}

/// A shard's graph as of a version, for a call that only reads.
#[derive(Debug)]
pub struct Look<'shard> {
    keys: &'shard Spans,
    graph: &'shard Partitions,
    past: &'shard Past,
    at: Version,
    touched: Touched,
}

impl<'shard> Look<'shard> {
    /// `graph`, whose past is `past`, of a shard that holds `keys`, as it was
    /// at `at`.
    pub(crate) const fn new(
        (keys, graph): (&'shard Spans, &'shard Partitions),
        past: &'shard Past,
        at: Version,
    ) -> Self {
        Self {
            keys,
            graph,
            past,
            at,
            touched: Touched::NONE,
        }
    }

    /// Stops a call when this replica has not held the graph since the
    /// version.
    const fn reaches(&self) -> Result<(), Abort> {
        if self.past.reaches(self.at.get()) {
            Ok(())
        } else {
            Err(Abort::Unreadable(Unreadable::Forgotten {
                at: self.at,
                horizon: Version::new(self.past.first()),
            }))
        }
    }
}

impl Graphing for Look<'_> {
    /// Stops with [`Abort::Unreadable`] when this replica has not held the
    /// graph since the version: another may have.
    fn read(&mut self, read: &GraphRead) -> Result<Finding, Abort> {
        held(self.keys, core::iter::once(read.vgp()))?;
        self.reaches()?;
        let at = self.at.get();
        Ok(self
            .past
            .read(self.graph, read, &(at, |version| version <= at)))
    }

    fn read_each(&mut self, reads: &[GraphRead]) -> Result<Vec<Finding>, Abort> {
        held(self.keys, reads.iter().map(GraphRead::vgp))?;
        self.reaches()?;
        let at = self.at.get();
        let sees = |version| version <= at;
        Ok(self.past.read_each(self.graph, reads, &(at, sees)))
    }

    fn list(&mut self, label: Option<NodeLabel>) -> Result<Option<Vec<GlobalVertexId>>, Abort> {
        let every = every_held(self.keys, label)?;
        self.reaches()?;
        let at = self.at.get();
        let page = |roster: &_| {
            Ok(self
                .past
                .list(self.graph, roster, (at, |version| version <= at)))
        };
        every.whole(MOST_LISTED, page)
    }

    /// A call that only reads changes nothing: it stops.
    fn make(&mut self, _change: Change) -> Result<Answer, Abort> {
        Err(Abort::Ungranted)
    }

    fn place(&mut self, _near: &[GlobalVertexId]) -> Result<Place, Abort> {
        Err(Abort::Ungranted)
    }

    fn touched(&self) -> &Touched {
        &self.touched
    }

    fn keys(&self) -> Option<&Spans> {
        Some(self.keys)
    }
}

/// A shard's graph as of a moment, for a call that only reads.
#[derive(Debug)]
pub struct Glance<'shard, M> {
    state: Reading<'shard, M>,
    moment: Deadline,
    touched: Touched,
}

impl<'shard, M> Glance<'shard, M> {
    /// What `state` was at `moment`.
    pub(crate) const fn new(state: Reading<'shard, M>, moment: Deadline) -> Self {
        Self {
            state,
            moment,
            touched: Touched::NONE,
        }
    }
}

/// Why a call stops that reads what `kv` cannot tell any more.
const fn forgotten<M: Keys>(kv: &KvStateOn<M>) -> Abort {
    let at = kv.version();
    Abort::Unreadable(Unreadable::Forgotten { at, horizon: at })
}

impl<M: Keys> Graphing for Glance<'_, M> {
    fn read(&mut self, read: &GraphRead) -> Result<Finding, Abort> {
        held(self.state.shard().keys(), core::iter::once(read.vgp()))?;
        self.state
            .graph_as_of(self.moment, read)
            .map_err(|_| forgotten(self.state.kv()))
    }

    fn read_each(&mut self, reads: &[GraphRead]) -> Result<Vec<Finding>, Abort> {
        held(self.state.shard().keys(), reads.iter().map(GraphRead::vgp))?;
        self.state
            .graph_each_as_of(self.moment, reads)
            .map_err(|_| forgotten(self.state.kv()))
    }

    fn list(&mut self, label: Option<NodeLabel>) -> Result<Option<Vec<GlobalVertexId>>, Abort> {
        let every = every_held(self.state.shard().keys(), label)?;
        let page = |roster: &_| self.state.vertices_as_of(self.moment, roster);
        every
            .whole(MOST_LISTED, page)
            .map_err(|_| forgotten(self.state.kv()))
    }

    /// A call that only reads changes nothing: it stops.
    fn make(&mut self, _change: Change) -> Result<Answer, Abort> {
        Err(Abort::Ungranted)
    }

    fn place(&mut self, _near: &[GlobalVertexId]) -> Result<Place, Abort> {
        Err(Abort::Ungranted)
    }

    fn touched(&self) -> &Touched {
        &self.touched
    }

    fn keys(&self) -> Option<&Spans> {
        Some(self.state.shard().keys())
    }
}
