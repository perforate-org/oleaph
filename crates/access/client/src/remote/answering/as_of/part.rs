//! What a shard holds of the graph and of the keys, as of a moment.

use std::borrow::Cow;
use std::ops::RangeInclusive;

use oleaph_gql::{Page, Stretch};
use oleaph_graph::{Finding, GlobalVertexId, GraphRead, Roster, Vgp};
use oleaph_shard::{Reading, Shard};
use oleaph_storage::group::{holds_partition, holds_partitions};
use oleaph_storage::{Deadline, End, KeyValue, Keys, Span, Unsettled, Version};

use crate::remote::{Sweep, Swept, bounds};

/// Why a shard cannot tell what it held.
#[derive(Debug, thiserror::Error)]
pub(super) enum Unread<E> {
    /// Not as of the moment: not yet, or not any more.
    #[error("the shard cannot tell: {0:?}")]
    Unsettled(Unsettled),
    /// It answered another read than it was asked.
    #[error("the graph answered another read")]
    Unlike,
    /// The medium of its keys failed.
    #[error(transparent)]
    Medium(E),
}

impl<E> From<Unsettled> for Unread<E> {
    fn from(unsettled: Unsettled) -> Self {
        Self::Unsettled(unsettled)
    }
}

/// A shard's part of a namespace, as of a moment.
#[derive(Debug)]
pub(super) struct Part<'s, M> {
    state: Reading<'s, M>,
    moment: Deadline,
}

impl<'s, M: Keys> Part<'s, M> {
    /// What `state` was at `moment`.
    pub(super) const fn new(state: Reading<'s, M>, moment: Deadline) -> Self {
        Self { state, moment }
    }

    /// The shard as it is now.
    pub(super) const fn shard(&self) -> &Shard {
        self.state.shard()
    }

    /// The last version of which the moment sees all.
    pub(super) fn version(&self) -> Result<Version, Unread<M::Error>> {
        Ok(self.state.as_of(self.moment)?.at())
    }

    /// Whether the shard holds partition `vgp`.
    pub(super) fn holds(&self, vgp: Vgp) -> bool {
        holds_partition(self.state.shard().keys(), vgp)
    }

    /// Whether the shard holds each of `vertices`.
    pub(super) fn holds_each(&self, vertices: &[GlobalVertexId]) -> bool {
        let mut runs = vertices.chunk_by(|a, b| a.vgp() == b.vgp());
        runs.all(|run| run.first().is_none_or(|vertex| self.holds(vertex.vgp())))
    }

    /// Whether the shard holds each of `partitions`.
    pub(super) fn holds_all(&self, partitions: &RangeInclusive<Vgp>) -> bool {
        holds_partitions(self.state.shard().keys(), partitions)
    }

    /// Whether the shard holds `key`.
    pub(super) fn holds_key(&self, key: &[u8]) -> bool {
        self.state.shard().keys().contains(key)
    }

    /// What `read` finds of its vertex.
    pub(super) fn vertex(&self, read: &GraphRead) -> Result<Finding, Unread<M::Error>> {
        Ok(self.state.graph_as_of(self.moment, read)?)
    }

    /// The vertices that `roster` lists.
    pub(super) fn list(&self, roster: &Roster) -> Result<Vec<GlobalVertexId>, Unread<M::Error>> {
        Ok(self.state.vertices_as_of(self.moment, roster)?)
    }

    /// What `key` held.
    pub(super) fn value(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Unread<M::Error>> {
        let view = self.state.as_of(self.moment)?;
        let value = view.get(key).map_err(Unread::Medium)?;
        Ok(value.map(Cow::into_owned))
    }

    /// The entries where `page` is, all of which the shard holds.
    pub(super) fn entries(&self, page: &Page) -> Result<Vec<KeyValue>, Unread<M::Error>> {
        let Stretch { start, end, .. } = &page.stretch;
        let Some(span) = Span::new(start.clone(), End::Before(end.clone())) else {
            return Ok(Vec::new());
        };
        let most = usize::try_from(page.most).unwrap_or(usize::MAX);
        let view = self.state.as_of(self.moment)?;
        let (first, last) = bounds(&span);
        let entries = view.walk(page.way, first, last).take(most);
        let entries = entries.map(|entry| {
            let (key, value) = entry.map_err(Unread::Medium)?;
            Ok((key.into_owned(), value.into_owned()))
        });
        entries.collect()
    }

    /// What `sweep` comes to; `None` when the shard does not hold what it
    /// begins with.
    pub(super) fn sweep(&self, sweep: &Sweep) -> Result<Option<Swept>, Unread<M::Error>> {
        let view = self.state.as_of(self.moment)?;
        let swept = sweep.among(self.state.shard().keys(), &view);
        swept.map_err(Unread::Medium)
    }
}
