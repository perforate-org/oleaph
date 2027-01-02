//! What a read sees of a shard's state, now and as of a moment.

use lara_graph::{Direction, EdgeLabel, NodeLabel};
use oleaph_graph::{
    Bounds, Common, Fans, Finding, GlobalVertexId, GraphRead, Neighbors, Partitions, Past, Refusal,
    Roster, Spot, Spots, Step,
};
use oleaph_storage::{
    Call, CallRan, Chance, Deadline, Footprint, Graphing as _, Keys, KvStateOn, Medium, Unsettled,
    Version, View, Witness,
};

use crate::shard::Shard;
use crate::sketch::{Look, Sketch};
use crate::weight::{self, Weight};

/// What a read reads of a shard's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Source {
    /// The state itself: the shard applies nothing while the read runs.
    State,
    /// A copy, which the read has as long as it likes.
    Copy,
}

/// What a read sees of a shard's state: the shard, its keys and its graph,
/// as they are while the read runs.
#[derive(Debug)]
pub struct Reading<'s, M> {
    shard: &'s Shard,
    kv: &'s KvStateOn<M>,
    graph: &'s Partitions,
    past: &'s Past,
    /// What applies to the shard from now on applies past this moment.
    pledged: Deadline,
    source: Source,
    /// Who notes what the reads look at, if someone wants to know.
    witness: Option<&'s dyn Witness>,
}

impl<M> Clone for Reading<'_, M> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M> Copy for Reading<'_, M> {}

impl<'s, M> Reading<'s, M> {
    /// What a read sees of `shard`, whose keys are `kv` and whose graph is
    /// `graph`, with how it was.
    pub(crate) const fn new(
        shard: &'s Shard,
        kv: &'s KvStateOn<M>,
        (graph, past): (&'s Partitions, &'s Past),
    ) -> Self {
        Self {
            shard,
            kv,
            graph,
            past,
            pledged: Deadline::ZERO,
            source: Source::State,
            witness: None,
        }
    }

    /// The same, whose reads as of a moment or a version `witness` notes, if there is one.
    #[must_use]
    pub const fn witnessed(self, witness: Option<&'s dyn Witness>) -> Self {
        Self { witness, ..self }
    }

    /// Tells the witness that `spots` of the graph are looked at.
    fn looked(self, spots: impl IntoIterator<Item = Spots>) {
        if let Some(witness) = self.witness {
            spots.into_iter().for_each(|spots| witness.spots(spots));
        }
    }

    /// The same, of a copy of the shard's state.
    #[must_use]
    pub const fn copied(self) -> Self {
        Self {
            source: Source::Copy,
            ..self
        }
    }

    /// What it reads: a read of the shard's state itself holds up its
    /// writes.
    #[must_use]
    pub const fn source(self) -> Source {
        self.source
    }

    /// The same of a shard whose leader sees to it that every command from
    /// now on applies past `pledged`: it tells what was as of a moment up to
    /// it, though the shard's clock is not past the moment.
    #[must_use]
    pub const fn pledged(self, pledged: Deadline) -> Self {
        Self { pledged, ..self }
    }

    /// The keys as of `moment`, as [`KvStateOn::as_of`] tells.
    ///
    /// # Errors
    ///
    /// As [`KvStateOn::as_of`].
    pub fn as_of(self, moment: Deadline) -> Result<View<'s, M>, Unsettled>
    where
        M: Keys,
    {
        let view = self.kv.as_of_by(moment, self.pledged)?;
        Ok(view.witnessed(self.witness))
    }

    /// The shard, whose keys tell what of its state it answers for: a read
    /// of any other may find what is left of a span the shard gave away,
    /// or the first of one on its way in.
    #[must_use]
    pub const fn shard(self) -> &'s Shard {
        self.shard
    }

    /// The shard's keys.
    #[must_use]
    pub const fn kv(self) -> &'s KvStateOn<M> {
        self.kv
    }

    /// The shard's graph.
    #[must_use]
    pub const fn graph(self) -> &'s Partitions {
        self.graph
    }

    /// Its graph for a call that is tried on it as it is now, and whose
    /// changes come to nothing.
    #[must_use]
    pub fn sketch(self) -> Sketch<'s>
    where
        M: Keys,
    {
        let graph = (self.shard.keys(), self.graph);
        Sketch::new(graph, Vec::new(), self.kv.version())
    }

    /// Runs `call` at `now` on it as it is, drawing of `chance` unless it has its
    /// own, and nothing changes: what it came
    /// to, with what it touched. `None` when it is not to run, or a transaction
    /// prepared here is in its way.
    ///
    /// # Errors
    ///
    /// When the medium of its keys fails.
    pub fn trace(
        self,
        call: &Call,
        (now, chance): (Deadline, Chance),
    ) -> Result<Option<CallRan>, M::Error>
    where
        M: Medium + Sync,
        M::Error: Send,
    {
        let Ok(kept) = self.kv.resolve(call, now)? else {
            return Ok(None);
        };
        let call = self.kv.opened(call, self.shard.keys());
        let (mut held, mut graph) = (self.kv, self.sketch());
        let ran = kept
            .drawing_from(call.chance_or(chance))
            .tracing()
            .run_beside(&call, now, (&mut held, &mut graph))?;
        let clear = |own: &CallRan| self.kv.contends(&call, own, graph.touched()).is_none();
        Ok(ran.ok().filter(clear))
    }

    /// Its graph as of version `at`, for a call that only reads.
    #[must_use]
    pub const fn look(self, at: Version) -> Look<'s> {
        let past = (self.past, self.witness);
        Look::new((self.shard.keys(), self.graph), past, at)
    }

    /// The bytes the shard takes, its keys and its graph.
    ///
    /// # Errors
    ///
    /// When the medium of its keys fails.
    pub fn footprint(self) -> Result<Footprint, M::Error>
    where
        M: Medium,
    {
        Weight::of(self.kv, self.graph).footprint()
    }

    /// The key to split the shard at so that what it holds, its keys and
    /// its graph, is cut in two halves as nearly even as whole keys and
    /// partitions allow, as [`KvStateOn::middle`] cuts its keys. A partition
    /// stays with the keys of its slot. `None` when no split leaves both
    /// sides something.
    ///
    /// # Errors
    ///
    /// When the medium of its keys fails.
    pub fn middle(self) -> Result<Option<Vec<u8>>, M::Error>
    where
        M: Medium,
    {
        Weight::of(self.kv, self.graph).middle()
    }

    /// The bytes its graph takes.
    pub(crate) fn graph_footprint(self) -> Footprint {
        weight::graph_footprint(self.graph)
    }

    /// The key to split the shard at so that its graph is cut in two halves,
    /// as [`weight::graph_middle`] says.
    pub(crate) fn graph_middle(self) -> Option<Vec<u8>> {
        weight::graph_middle(self.graph)
    }

    /// Runs `read` in the graph as of `moment`, as
    /// [`KvStateOn::as_of`] reads the keys.
    ///
    /// # Errors
    ///
    /// The outer error as [`KvStateOn::as_of`] says, and
    /// [`Unsettled::Forgotten`] when this replica has not held the graph
    /// since `moment`: another may have. The inner one as
    /// [`Past::read`] says.
    pub fn graph_as_of(self, moment: Deadline, read: &GraphRead) -> Result<Finding, Unsettled>
    where
        M: Keys,
    {
        self.looked(Spot::read_by(read));
        let view = self.graph_view(moment)?;
        let sees = |version| view.sees(Version::new(version));
        Ok(self.past.read(self.graph, read, &(view.at().get(), sees)))
    }

    /// Runs each of `reads` in the graph as of `moment`, as
    /// [`Self::graph_as_of`] does: what each finds, in their order.
    ///
    /// # Errors
    ///
    /// As [`Self::graph_as_of`]'s outer error.
    pub fn graph_each_as_of(
        self,
        moment: Deadline,
        reads: &[GraphRead],
    ) -> Result<Vec<Finding>, Unsettled>
    where
        M: Keys,
    {
        self.looked(reads.iter().filter_map(Spot::read_by));
        let view = self.graph_view(moment)?;
        let sees = |version| view.sees(Version::new(version));
        Ok(self
            .past
            .read_each(self.graph, reads, &(view.at().get(), sees)))
    }

    /// Where the edges of `label` lead in `direction` from each of `vertices`
    /// in the graph as of `moment`, in one list.
    ///
    /// # Errors
    ///
    /// The outer error as [`Self::graph_as_of`]'s; the inner one says why one
    /// of them is not read.
    pub fn fans_as_of(
        self,
        moment: Deadline,
        vertices: &[GlobalVertexId],
        (label, direction): (EdgeLabel, Direction),
    ) -> Result<Result<Fans, Refusal>, Unsettled>
    where
        M: Keys,
    {
        self.looked(along(vertices, Step::new(label, direction)));
        let view = self.graph_view(moment)?;
        let seen = (view.at().get(), |version| view.sees(Version::new(version)));
        Ok(self
            .past
            .fans(self.graph, vertices, (label, direction), &seen))
    }

    /// How many edges of `label` went in `direction` from each of `vertices` as
    /// of `moment`.
    ///
    /// # Errors
    ///
    /// As [`Self::graph_as_of`].
    pub fn degrees_as_of(
        self,
        moment: Deadline,
        vertices: &[GlobalVertexId],
        (label, direction): (EdgeLabel, Direction),
    ) -> Result<Result<Vec<u32>, Refusal>, Unsettled>
    where
        M: Keys,
    {
        self.looked(along(vertices, Step::new(label, direction)));
        let view = self.graph_view(moment)?;
        let seen = (view.at().get(), |version| view.sees(Version::new(version)));
        Ok(self
            .past
            .degrees(self.graph, vertices, (label, direction), &seen))
    }

    /// Whether each of `vertices` was there and carried `label` as of
    /// `moment`.
    ///
    /// # Errors
    ///
    /// As [`Self::graph_as_of`]'s outer error.
    pub fn carry_as_of(
        self,
        moment: Deadline,
        vertices: &[GlobalVertexId],
        label: NodeLabel,
    ) -> Result<Vec<bool>, Unsettled>
    where
        M: Keys,
    {
        self.looked(
            vertices
                .iter()
                .filter_map(|vertex| Spot::read_by(&GraphRead::Labels(*vertex))),
        );
        let view = self.graph_view(moment)?;
        let seen = (view.at().get(), |version| view.sees(Version::new(version)));
        Ok(self.past.carry(self.graph, vertices, label, &seen))
    }

    /// The vertices `common` finds in the graph as of `moment`, as
    /// [`Self::graph_as_of`] reads it.
    ///
    /// # Errors
    ///
    /// The outer error as [`Self::graph_as_of`]'s, and the inner one as
    /// [`Past::common`] says.
    pub fn common_as_of(
        self,
        moment: Deadline,
        common: &Common,
    ) -> Result<Result<Vec<GlobalVertexId>, Refusal>, Unsettled>
    where
        M: Keys,
    {
        let reads = common.reads().map(GraphRead::Neighbors);
        self.looked(reads.iter().filter_map(Spot::read_by));
        let view = self.graph_view(moment)?;
        let seen = (view.at().get(), |version| view.sees(Version::new(version)));
        Ok(self.past.common(self.graph, common, &seen))
    }

    /// The vertices `roster` finds in the graph as of `moment`, as
    /// [`Self::graph_as_of`] reads it.
    ///
    /// # Errors
    ///
    /// As [`Self::graph_as_of`]'s outer error.
    pub fn vertices_as_of(
        self,
        moment: Deadline,
        roster: &Roster,
    ) -> Result<Vec<GlobalVertexId>, Unsettled>
    where
        M: Keys,
    {
        let view = self.graph_view(moment)?;
        let sees = |version| view.sees(Version::new(version));
        let listed = self.past.list(self.graph, roster, (view.at().get(), sees));
        self.looked([Spot::listed_by(roster, &listed)]);
        Ok(listed)
    }

    /// The vertices of those [`Self::vertices_as_of`] finds that have an edge, as
    /// [`Past::tied`] tells.
    ///
    /// # Errors
    ///
    /// As [`Self::graph_as_of`]'s outer error.
    pub fn tied_as_of(
        self,
        moment: Deadline,
        roster: &Roster,
    ) -> Result<Vec<GlobalVertexId>, Unsettled>
    where
        M: Keys,
    {
        let view = self.graph_view(moment)?;
        let sees = |version| view.sees(Version::new(version));
        Ok(self.past.tied(self.graph, roster, (view.at().get(), sees)))
    }

    /// The vertices that carried `label` as of `moment`, but for some of those
    /// that had a value that one of `bounds` rules out, as [`Past::sifted`]
    /// tells.
    ///
    /// # Errors
    ///
    /// As [`Self::graph_as_of`]'s outer error.
    pub fn sifted_as_of(
        self,
        moment: Deadline,
        (label, bounds): (NodeLabel, &[Bounds]),
    ) -> Result<Vec<GlobalVertexId>, Unsettled>
    where
        M: Keys,
    {
        let view = self.graph_view(moment)?;
        let sees = |version| view.sees(Version::new(version));
        let until = view.at().get();
        self.looked(Spot::sifted_by(label, bounds));
        let sifted = self.past.sifted(self.graph, (label, bounds), (until, sees));
        Ok(sifted)
    }

    /// How many vertices `roster`, which begins with a partition, finds as
    /// [`Self::vertices_as_of`] does, were it to want them all.
    ///
    /// # Errors
    ///
    /// As [`Self::graph_as_of`]'s outer error.
    pub fn count_as_of(self, moment: Deadline, roster: &Roster) -> Result<u64, Unsettled>
    where
        M: Keys,
    {
        self.looked([Spot::counted_by(roster)]);
        let view = self.graph_view(moment)?;
        let sees = |version| view.sees(Version::new(version));
        Ok(self.past.count(self.graph, roster, (view.at().get(), sees)))
    }

    /// The keys as of `moment`, whose versions the graph's past reaches.
    fn graph_view(self, moment: Deadline) -> Result<View<'s, M>, Unsettled>
    where
        M: Keys,
    {
        let view = self.as_of(moment)?;
        if self.past.reaches(view.at().get()) {
            Ok(view)
        } else {
            Err(Unsettled::Forgotten)
        }
    }
}

/// Where a read of the edges along `step` of each of `vertices` looks.
fn along(vertices: &[GlobalVertexId], step: Step) -> impl Iterator<Item = Spots> {
    let reads = vertices
        .iter()
        .map(move |vertex| Neighbors::along(*vertex, step));
    reads.filter_map(|read| Spot::read_by(&GraphRead::Neighbors(read)))
}

#[cfg(test)]
mod tests {
    use std::ops::Bound;
    use std::sync::Mutex;

    use lara_graph::{Direction, EdgeLabel, NodeId};
    use oleaph_graph::{GlobalVertexId, GraphRead, Neighbors, Spot, Spots, Vgp};
    use oleaph_storage::{Deadline, Witness};

    use super::{Reading, Source};
    use crate::state::ShardState;

    #[test]
    fn a_read_knows_a_copy_from_the_state_itself() {
        let state = ShardState::default();
        let reading = Reading::from(&state);
        assert_eq!(reading.source(), Source::State);
        assert_eq!(reading.copied().source(), Source::Copy);
    }

    /// Where of the graph was looked.
    #[derive(Debug, Default)]
    struct Looked(Mutex<Vec<Spots>>);

    impl Witness for Looked {
        fn key(&self, _key: &[u8]) {}

        fn keys(&self, _start: Bound<&[u8]>, _end: Bound<&[u8]>) {}

        fn spots(&self, spots: Spots) {
            self.0.lock().unwrap().push(spots);
        }

        fn expires(&self, _deadline: Deadline) {}
    }

    #[test]
    fn a_read_of_many_looks_where_one_of_each_would() {
        let state = ShardState::default();
        let vertices = [1, 2].map(|node| GlobalVertexId::new(Vgp::new(3), NodeId::new(node)));
        let along = (EdgeLabel::new(4), Direction::Incoming);
        let each = vertices.map(|vertex| {
            let read = GraphRead::Neighbors(Neighbors::new(vertex, along.0, along.1));
            Spot::read_by(&read).unwrap()
        });
        let (fans, degrees) = (Looked::default(), Looked::default());
        let reading = Reading::from(&state);
        let now = Deadline::from_millis(1);
        let _fans = reading
            .witnessed(Some(&fans))
            .fans_as_of(now, &vertices, along);
        let _degrees = reading
            .witnessed(Some(&degrees))
            .degrees_as_of(now, &vertices, along);
        assert_eq!(fans.0.into_inner().unwrap(), each);
        assert_eq!(degrees.0.into_inner().unwrap(), each);
    }
}
