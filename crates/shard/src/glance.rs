//! A shard's graph as of a moment, for a call that only reads.

use lara_graph::NodeLabel;
use oleaph_graph::{Answer, Change, Finding, GlobalVertexId, GraphRead, Place, Touched};
use oleaph_storage::{Abort, Deadline, Graphing, Keys, KvStateOn, MOST_LISTED, Spans, Unreadable};

use crate::reading::Reading;
use crate::sketch::{every_held, held};

/// A shard's graph as of a moment, for a call that only reads.
#[derive(Debug)]
pub struct Glance<'shard, M> {
    state: Reading<'shard, M>,
    moment: Deadline,
    touched: Touched,
}

impl<'shard, M> Glance<'shard, M> {
    /// What `state` was at `moment`.
    #[must_use]
    pub const fn new(state: Reading<'shard, M>, moment: Deadline) -> Self {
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
