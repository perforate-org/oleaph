//! How much a query reads of a graph.

use std::sync::atomic::{AtomicU64, Ordering};

use lara_graph::{Direction, EdgeLabel, NodeLabel};
use leaph_gql::value::uuid::Uuid;
use oleaph_graph::{Ask, Bounds, Fans, GlobalVertexId, Refusal, Vgp};

use crate::catalog::index::entry::Stretch;
use crate::catalog::index::scoring::{Scored, Scoring};
use crate::catalog::table::preset::Uuids;
use crate::catalog::table::sequence::{Resume, Sequence};
use crate::run::graph::{
    Beginning, Counted, Distance, Graph, Heeded, Listing, Notice, Page, Paged, RecordOf,
};

/// A graph, and how many vertices and edges were read of it: those that it
/// listed, those that an index told of and those that a vertex led to. What
/// they have is read with them, and not counted again.
#[derive(Debug)]
pub struct Tallied<'g, G> {
    graph: &'g G,
    rows: AtomicU64,
}

impl<'g, G> Tallied<'g, G> {
    /// `graph`, of which nothing was read.
    #[must_use]
    pub const fn new(graph: &'g G) -> Self {
        Self {
            graph,
            rows: AtomicU64::new(0),
        }
    }

    /// How many were read.
    #[must_use]
    pub fn rows(&self) -> u64 {
        self.rows.load(Ordering::Relaxed)
    }

    /// So many more were read where the graph is.
    pub(super) fn add(&self, more: u64) {
        let _before = self.rows.fetch_add(more, Ordering::Relaxed);
    }

    /// So many were read at once, by what they were found with.
    fn found(&self, more: impl Iterator<Item = usize>) {
        let more = more.fold(0, usize::saturating_add);
        self.add(u64::try_from(more).unwrap_or(u64::MAX));
    }

    /// What it counts for.
    pub(super) const fn whole(&self) -> &'g G {
        self.graph
    }
}

impl<G: Graph> Graph for Tallied<'_, G> {
    type Error = G::Error;

    const DISTANCE: Distance = G::DISTANCE;

    fn has(&self, vgp: Vgp) -> bool {
        self.graph.has(vgp)
    }

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, G::Error> {
        let found = self.graph.read(asks).await?;
        self.found(found.iter().flatten().map(A::edges));
        Ok(found)
    }

    async fn fans(
        &self,
        vertices: &[GlobalVertexId],
        label: EdgeLabel,
        direction: Direction,
    ) -> Result<Option<Fans>, G::Error> {
        let fans = self.graph.fans(vertices, label, direction).await?;
        self.found(fans.iter().map(|fans| fans.others().len()));
        Ok(fans)
    }

    async fn degrees(
        &self,
        vertices: &[GlobalVertexId],
        label: EdgeLabel,
        direction: Direction,
    ) -> Result<Option<Vec<u32>>, G::Error> {
        self.graph.degrees(vertices, label, direction).await
    }

    async fn labeled(
        &self,
        vertices: &[GlobalVertexId],
        label: NodeLabel,
    ) -> Result<Option<Vec<bool>>, G::Error> {
        self.graph.labeled(vertices, label).await
    }

    async fn see_records(
        &self,
        records: &[RecordOf],
        see: impl FnMut(usize, Option<&[u8]>) + Send,
    ) -> Result<(), G::Error> {
        self.graph.see_records(records, see).await
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, G::Error> {
        self.graph.records(records).await
    }

    async fn records_within(
        &self,
        records: &[RecordOf],
        most: usize,
    ) -> Result<Option<Vec<Option<Vec<u8>>>>, G::Error> {
        self.graph.records_within(records, most).await
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, G::Error> {
        let listed = self.graph.vertices(label).await?;
        self.found(std::iter::once(listed.len()));
        Ok(listed)
    }

    async fn sifted(
        &self,
        label: NodeLabel,
        bounds: &[Bounds],
    ) -> Result<Vec<GlobalVertexId>, G::Error> {
        let listed = self.graph.sifted(label, bounds).await?;
        self.found(std::iter::once(listed.len()));
        Ok(listed)
    }

    async fn count(&self, label: Option<NodeLabel>) -> Result<u64, G::Error> {
        self.graph.count(label).await
    }

    fn sees_every_end(&self) -> bool {
        self.graph.sees_every_end()
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, G::Error> {
        let listing = self.graph.listing(stretches).await?;
        self.found(listing.entries.iter().map(Vec::len));
        Ok(listing)
    }

    async fn beginnings(&self, beginnings: &[Beginning]) -> Result<Listing, G::Error> {
        let listing = self.graph.beginnings(beginnings).await?;
        self.found(listing.entries.iter().map(Vec::len));
        Ok(listing)
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, G::Error> {
        let found = self.graph.paged(pages).await?;
        self.found(found.iter().map(|page| page.entries.len()));
        Ok(found)
    }

    async fn scored(&self, scorings: &[Scoring]) -> Result<Vec<Scored>, G::Error> {
        let scored = self.graph.scored(scorings).await?;
        self.found(scored.iter().map(|scored| match scored {
            Scored::Told(told) => told.iter().map(Vec::len).sum(),
            Scored::Unbuilt | Scored::Never => 0,
        }));
        Ok(scored)
    }

    async fn numbers(
        &self,
        sequence: Sequence,
        count: usize,
    ) -> Result<Counted<Vec<i64>>, G::Error> {
        self.graph.numbers(sequence, count).await
    }

    async fn reached(&self, sequence: Sequence) -> Result<Option<i64>, G::Error> {
        self.graph.reached(sequence).await
    }

    async fn resume(
        &self,
        sequence: Sequence,
        number: i64,
        resume: Resume,
    ) -> Result<Counted<()>, G::Error> {
        self.graph.resume(sequence, number, resume).await
    }

    fn uuids(&self, uuids: Uuids, count: usize) -> Result<Vec<Uuid>, G::Error> {
        self.graph.uuids(uuids, count)
    }

    fn notify(&self, notices: Vec<Notice>) -> Heeded {
        self.graph.notify(notices)
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::fmt;
    use std::future::ready;

    use futures_util::FutureExt as _;
    use lara_graph::NodeLabel;
    use leaph_gql::value::uuid::Uuid;
    use oleaph_codec::Order;
    use oleaph_graph::{Ask, Bounds, GlobalVertexId, Refusal, Vgp};

    use super::Tallied;
    use crate::IndexId;
    use crate::catalog::Catalog;
    use crate::catalog::index::entry::Stretch;
    use crate::catalog::index::scoring::{Among, Look, Population, Scored, Scoring, Topic};
    use crate::catalog::mark::Mark;
    use crate::catalog::table::alteration::tests::done;
    use crate::catalog::table::preset::Uuids;
    use crate::catalog::table::sequence::{Resume, Sequence};
    use crate::run::graph::{
        Beginning, Counted, Graph, Heeded, Listing, Notice, Page, Paged, RecordOf,
    };

    /// Says of each thing what no graph does that was not asked, and of the
    /// ends of edges whether it sees `EVERY` one.
    #[derive(Debug)]
    struct Told<const EVERY: bool>;

    impl<const EVERY: bool> Graph for Told<EVERY> {
        type Error = Infallible;

        async fn read<A: Ask + Send + Sync>(
            &self,
            _: &[A],
        ) -> Result<Vec<Result<A::Found, Refusal>>, Infallible> {
            Ok(Vec::new())
        }

        async fn records(&self, _: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Infallible> {
            Ok(Vec::new())
        }

        async fn vertices(&self, _: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Infallible> {
            Ok(Vec::new())
        }

        async fn sifted(
            &self,
            _: NodeLabel,
            bounds: &[Bounds],
        ) -> Result<Vec<GlobalVertexId>, Infallible> {
            let vertex = GlobalVertexId::from_bits(1).unwrap();
            Ok(vec![vertex; bounds.len().saturating_add(3)])
        }

        fn sees_every_end(&self) -> bool {
            EVERY
        }

        async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, Infallible> {
            Ok(Listing {
                mark: Mark::default().next(),
                entries: vec![vec![(vec![1], vec![2]); 3]; stretches.len()],
            })
        }

        async fn beginnings(&self, beginnings: &[Beginning]) -> Result<Listing, Infallible> {
            Ok(Listing {
                mark: Mark::default().next(),
                entries: vec![vec![(vec![1], vec![2]); 2]; beginnings.len()],
            })
        }

        async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Infallible> {
            let page = Paged {
                mark: Mark::default().next(),
                entries: vec![(vec![1], vec![2]); 5],
            };
            Ok(vec![page; pages.len()])
        }

        async fn scored(&self, _: &[Scoring]) -> Result<Vec<Scored>, Infallible> {
            let vertex = GlobalVertexId::from_bits(1).unwrap();
            Ok(vec![
                Scored::Unbuilt,
                Scored::Told(vec![vec![(vertex, 0.5); 4], vec![(vertex, 0.5); 3]]),
            ])
        }

        fn numbers(
            &self,
            _: Sequence,
            count: usize,
        ) -> impl Future<Output = Result<Counted<Vec<i64>>, Infallible>> + Send {
            ready(Ok(Counted::Done((40..).take(count).collect())))
        }

        async fn reached(&self, _: Sequence) -> Result<Option<i64>, Infallible> {
            Ok(Some(39))
        }

        async fn resume(&self, _: Sequence, _: i64, _: Resume) -> Result<Counted<()>, Infallible> {
            Ok(Counted::Gone)
        }

        fn uuids(&self, _: Uuids, count: usize) -> Result<Vec<Uuid>, Infallible> {
            Ok(vec![Uuid::from_bytes([7; 16]); count])
        }

        fn notify(&self, _: Vec<Notice>) -> Heeded {
            Heeded::Whoever
        }
    }

    /// What `asked` comes to, of the graph and of what counts for it, and how
    /// many it counted.
    fn both<T: PartialEq + fmt::Debug>(
        asked: impl Fn(&Told<false>) -> T,
        counted: impl Fn(&Tallied<'_, Told<false>>) -> T,
    ) -> u64 {
        let graph = Told;
        let tallied = Tallied::new(&graph);
        assert_eq!(counted(&tallied), asked(&graph));
        tallied.rows()
    }

    /// Asks the same of both.
    macro_rules! both {
        ($graph:ident => $asked:expr) => {
            both(|$graph| $asked, |$graph| $asked)
        };
    }

    #[test]
    fn whoever_counts_tells_what_the_graph_tells() {
        let stretches = [Stretch::default(), Stretch::default()];
        let listing = both!(graph => graph.listing(&stretches).now_or_never().unwrap());
        assert_eq!(listing, 6);
        let beginnings = stretches.map(|stretch| Beginning { stretch, most: 2 });
        let begun = both!(graph => graph.beginnings(&beginnings).now_or_never().unwrap());
        assert_eq!(begun, 4);
        let page = Page {
            partition: Vgp::new(1),
            stretch: Stretch::default(),
            order: Order::Ascending,
            most: 5,
        };
        let pages = [page];
        let entries = both!(graph => graph.paged(&pages).now_or_never().unwrap());
        assert_eq!(entries, 5);
        let scoring = Scoring {
            looks: vec![Look {
                index: IndexId::new(1),
                topic: Topic::Words("a".into()),
            }],
            among: Among::Best(7),
            counted: Population::all(),
        };
        let scorings = [scoring];
        let scored = both!(graph => graph.scored(&scorings).now_or_never().unwrap());
        assert_eq!(scored, 7);
        let label = NodeLabel::new(1);
        let sifted = both!(graph => graph.sifted(label, &[]).now_or_never().unwrap());
        assert_eq!(sifted, 3);
    }

    #[test]
    fn what_is_no_part_of_the_graph_is_not_counted() {
        let serial = "CREATE TABLE t (no SERIAL)";
        let (catalog, rows) = done(&Catalog::default(), serial);
        let columns = catalog.table(rows).unwrap().columns();
        let sequence = columns[0].sequence(rows).unwrap();
        for read in [
            both!(graph => graph.numbers(sequence, 2).now_or_never().unwrap()),
            both!(graph => graph.reached(sequence).now_or_never().unwrap()),
            both!(graph => graph.resume(sequence, 7, Resume::After).now_or_never().unwrap()),
            both!(graph => graph.uuids(Uuids::Random, 2)),
            both!(graph => graph.notify(Vec::new())),
        ] {
            assert_eq!(read, 0);
        }
        assert!(Tallied::new(&Told::<true>).sees_every_end());
        assert!(!Tallied::new(&Told::<false>).sees_every_end());
    }
}
