//! What a shard holds of the graph and of the keys, as of a moment.

use std::borrow::Cow;
use std::ops::RangeInclusive;

use lara_graph::{Direction, EdgeLabel, NodeLabel};
use oleaph_gql::{Mark, Page, RecordOf, Stretch};
use oleaph_graph::{
    Ask, Bounds, Common, Fans, Finding, GlobalVertexId, GraphRead, Refusal, Roster, Vgp,
};
use oleaph_shard::{Reading, Shard, Source};
use oleaph_storage::group::{holds_partition, holds_partitions, roster};
use oleaph_storage::{
    Deadline, End, KeyRow, KeyValue, Keys, Lifetime, Limit, Order, Span, Unsettled, Version, Window,
};

use super::sweep::sweep;
use crate::remote::{Mind, Reached, Swept};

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
    /// It is more than the shard is to read at once.
    #[error("it is too much to read at once")]
    TooMuch,
}

impl<E> From<Unsettled> for Unread<E> {
    fn from(unsettled: Unsettled) -> Self {
        Self::Unsettled(unsettled)
    }
}

/// What each of some `A` finds, or why the graph read nothing.
type Answers<A> = Vec<Result<<A as Ask>::Found, Refusal>>;

/// A shard's part of a space, as of a moment.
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

    /// What it reads.
    pub(super) const fn source(&self) -> Source {
        self.state.source()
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

    /// Whether the shard holds all of the space's graph and its indexes.
    pub(super) fn holds_graph(&self) -> bool {
        self.holds_all(&roster(None).partitions()) && self.holds_key(&Mark::read_key())
    }

    /// Whether the shard holds `key`.
    pub(super) fn holds_key(&self, key: &[u8]) -> bool {
        self.state.shard().keys().contains(key)
    }

    /// What each of `reads` finds of its vertex, in their order.
    pub(super) fn vertex_each(
        &self,
        reads: &[GraphRead],
    ) -> Result<Vec<Finding>, Unread<M::Error>> {
        Ok(self.state.graph_each_as_of(self.moment, reads)?)
    }

    /// What each of `asks` finds of its vertex, in their order.
    pub(super) fn answers<A: Ask>(&self, asks: &[A]) -> Result<Answers<A>, Unread<M::Error>> {
        let reads: Vec<_> = asks.iter().map(|ask| ask.read()).collect();
        let found = self.vertex_each(&reads)?.into_iter();
        let found = found.map(|found| match found {
            Ok(found) => Ok(Ok(A::found(found).ok_or(Unread::Unlike)?)),
            Err(refusal) => Ok(Err(refusal)),
        });
        found.collect()
    }

    /// The vertices that `common` finds.
    pub(super) fn common(&self, common: &Common) -> Result<Reached, Unread<M::Error>> {
        Ok(self.state.common_as_of(self.moment, common)?)
    }

    /// Where the edges under `label` lead in `direction` from each of
    /// `vertices`; `None` when one of them is not read.
    pub(super) fn fans_of(
        &self,
        vertices: &[GlobalVertexId],
        along: (EdgeLabel, Direction),
    ) -> Result<Option<Fans>, Unread<M::Error>> {
        Ok(self.state.fans_as_of(self.moment, vertices, along)?.ok())
    }

    /// How many edges under `label` go in `direction` from each of `vertices`;
    /// `None` when one of them is not read.
    pub(super) fn degrees_of(
        &self,
        vertices: &[GlobalVertexId],
        along: (EdgeLabel, Direction),
    ) -> Result<Option<Vec<u32>>, Unread<M::Error>> {
        Ok(self.state.degrees_as_of(self.moment, vertices, along)?.ok())
    }

    /// Whether each of `vertices` was there and carried `label`.
    pub(super) fn carry(
        &self,
        vertices: &[GlobalVertexId],
        label: NodeLabel,
    ) -> Result<Vec<bool>, Unread<M::Error>> {
        Ok(self.state.carry_as_of(self.moment, vertices, label)?)
    }

    /// Has `see` see what each of `records` held, with its place among them.
    pub(super) fn see_each(
        &self,
        records: &[RecordOf],
        see: impl FnMut(usize, Option<&[u8]>),
    ) -> Result<(), Unread<M::Error>> {
        let view = self.state.as_of(self.moment)?;
        let mut keys = KeyRow::new();
        for record in records {
            keys.push(&record.key());
        }
        view.get_each(&keys, see).map_err(Unread::Medium)
    }

    /// The vertices that `roster` lists.
    pub(super) fn list(&self, roster: &Roster) -> Result<Vec<GlobalVertexId>, Unread<M::Error>> {
        Ok(self.state.vertices_as_of(self.moment, roster)?)
    }

    /// The vertices that `roster` lists which have an edge.
    pub(super) fn tied(&self, roster: &Roster) -> Result<Vec<GlobalVertexId>, Unread<M::Error>> {
        Ok(self.state.tied_as_of(self.moment, roster)?)
    }

    /// The vertices with `label`, but for some of those that have a value that
    /// one of `bounds` rules out.
    pub(super) fn list_sifted(
        &self,
        label: NodeLabel,
        bounds: &[Bounds],
    ) -> Result<Vec<GlobalVertexId>, Unread<M::Error>> {
        Ok(self.state.sifted_as_of(self.moment, (label, bounds))?)
    }

    /// How many vertices `roster` would list, were it to want them all.
    pub(super) fn count_listed(&self, roster: &Roster) -> Result<u64, Unread<M::Error>> {
        Ok(self.state.count_as_of(self.moment, roster)?)
    }

    /// What `key` held.
    pub(super) fn value(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Unread<M::Error>> {
        let view = self.state.as_of(self.moment)?;
        let value = view.get(key).map_err(Unread::Medium)?;
        Ok(value.map(Cow::into_owned))
    }

    /// How long what `key` held is there, unless it held nothing.
    pub(super) fn lifetime(&self, key: &[u8]) -> Result<Option<Lifetime>, Unread<M::Error>> {
        let view = self.state.as_of(self.moment)?;
        let stored = view.stored(key).map_err(Unread::Medium)?;
        let lifetime = stored.map(|(_, lifetime)| lifetime);
        Ok(lifetime.filter(|lifetime| lifetime.lives_at(self.moment)))
    }

    /// The entries where `page` is, all of which the shard holds.
    pub(super) fn entries(&self, page: &Page) -> Result<Vec<KeyValue>, Unread<M::Error>> {
        self.within(&page.stretch, page.order, page.most.into())
    }

    /// The first `most` entries of `stretch` in `order`, all of which the
    /// shard holds.
    pub(super) fn within(
        &self,
        stretch: &Stretch,
        order: Order,
        most: u64,
    ) -> Result<Vec<KeyValue>, Unread<M::Error>> {
        let Stretch { start, end, .. } = stretch;
        let Some(span) = Span::new(start.clone(), End::Before(end.clone())) else {
            return Ok(Vec::new());
        };
        let window = Window::new(span, order, Limit::entries(most));
        let view = self.state.as_of(self.moment)?;
        let entries = view.window(&window).map(|entry| {
            let (key, value) = entry.map_err(Unread::Medium)?;
            Ok((key.into_owned(), value.into_owned()))
        });
        entries.collect()
    }

    /// What `window` comes to; `None` when the shard does not hold what it
    /// begins with.
    pub(super) fn sweep(&self, window: &Window) -> Result<Option<Swept>, Unread<M::Error>> {
        let view = self.state.as_of(self.moment)?;
        let swept = sweep(window, self.state.shard().keys(), &view);
        swept.map_err(Unread::Medium)
    }

    /// Looks at all of `mind`, for whoever wants to hear of a change of it: the
    /// last version seen, or `None` when the shard does not hold all of it.
    pub(super) fn mind(&self, mind: &Mind) -> Result<Option<Version>, Unread<M::Error>> {
        let held = self.state.shard().keys().head(mind.span());
        if !matches!(held, Some((_, None))) {
            return Ok(None);
        }
        let view = self.state.as_of(self.moment)?;
        view.mind(mind.span());
        let ends = mind.ends().iter().filter(|key| mind.span().contains(key));
        for key in ends {
            let _held = view.get(key).map_err(Unread::Medium)?;
        }
        Ok(Some(view.at()))
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;
    use oleaph_gql::{Apart, Graph as _, Page, Stretch};
    use oleaph_graph::Vgp;
    use oleaph_shard::{Epoch, Shard, ShardId, ShardState, SpaceId, Split};
    use oleaph_storage::group::beside;
    use oleaph_storage::{Command, Deadline, KvState, Order, Sure as _, Version, WriteBatch};

    use super::Part;

    #[test]
    fn a_shard_lists_no_vertices_for_the_whole_space() {
        let whole = Shard::whole(SpaceId::DEFAULT, ShardId::new(5));
        let state = ShardState::new(whole, KvState::default());
        let part = Part::new((&state).into(), Deadline::ZERO);
        let listed = part.vertices(None).now_or_never().unwrap();
        assert!(matches!(listed, Err(Apart::Everywhere)), "{listed:?}");
    }

    #[test]
    fn the_entries_of_a_page_are_the_first_from_the_end_that_it_is_read_from() {
        let whole = Shard::whole(SpaceId::DEFAULT, ShardId::new(5));
        let mut state = ShardState::new(whole, KvState::default());
        let batch = ["a", "b", "c", "d"].into_iter();
        let batch = batch.fold(WriteBatch::new(), |batch, key| batch.put(key, "v"));
        let now = Deadline::from_millis(10);
        for (at, moment, some) in [
            (1, now, batch),
            (2, Deadline::from_millis(20), WriteBatch::new()),
        ] {
            let command = Command::Kv(some);
            let _put = state
                .apply_noting(Version::new(at), moment, command, |_| {})
                .sure();
        }
        let keys = |end: &str, order, most| {
            let mut stretch = Stretch::default();
            stretch.start = b"b".to_vec();
            stretch.end = end.into();
            let page = Page {
                partition: Vgp::new(0),
                stretch,
                order,
                most,
            };
            let part = Part::new((&state).into(), now);
            let paged = part.paged(&[page]).now_or_never().unwrap().unwrap();
            let entries = paged.into_iter().flat_map(|paged| paged.entries);
            entries.flat_map(|(key, _)| key).collect::<Vec<_>>()
        };
        assert_eq!(keys("d", Order::Ascending, 9), b"bc");
        assert_eq!(keys("d", Order::Descending, 1), b"c");
        assert_eq!(keys("b", Order::Ascending, 9), b"", "it is empty");
    }
    #[test]
    fn a_part_has_the_partitions_that_its_shard_holds() {
        let whole = Shard::whole(SpaceId::DEFAULT, ShardId::new(5));
        let at = beside(Vgp::new(7));
        let split = Split::new(at, ShardId::new(6), Epoch::ZERO);
        let halves = whole.split(&split).unwrap();
        let state = ShardState::new(halves.left().clone(), KvState::default());
        let part = Part::new((&state).into(), Deadline::from_millis(10));
        let has = [6, 7].map(|vgp| part.has(Vgp::new(vgp)));
        assert_eq!(has, [true, false]);
        let all = [&whole, halves.left(), halves.right()].map(|shard| {
            let held = ShardState::new(shard.clone(), KvState::default());
            Part::new((&held).into(), Deadline::from_millis(10)).holds_graph()
        });
        assert_eq!(all, [true, false, false], "half a graph is not all of it");
    }
}
