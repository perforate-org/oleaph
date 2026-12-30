//! A graph that is all in one part, which answers whole queries.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::FutureExt as _;
use lara_graph::NodeLabel;
use oleaph_gql::{
    Allowed, Apart, Carried, Distance, Effort, Fragment, Graph, Listing, Named, Page, Paged,
    Parsed, Parted, Posed, Query, Question, RecordOf, Scored, Scoring, Stretch, Told, Uuid, Uuids,
    View, Viewed,
};
use oleaph_graph::{Ask, Bounds, GlobalVertexId, Refusal};

use super::{Held, Link, Node, name, named};
use crate::written::people;

/// How many rows a question may take and make at first.
const FEW: usize = 12;

/// All of a [`Held`] as whoever answers for part of a graph reads it.
struct All<'h>(&'h Held);

/// What reading a [`Held`] came to, which never fails.
fn sure<T>(read: impl Future<Output = Result<T, Infallible>>) -> T {
    let Ok(read) = read.now_or_never().unwrap();
    read
}

impl Graph for All<'_> {
    type Error = Apart<Infallible>;

    const DISTANCE: Distance = Distance::Near;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Apart<Infallible>> {
        Ok(sure(self.0.read(asks)))
    }

    async fn records(
        &self,
        records: &[RecordOf],
    ) -> Result<Vec<Option<Vec<u8>>>, Apart<Infallible>> {
        Ok(sure(self.0.records(records)))
    }

    async fn vertices(
        &self,
        label: Option<NodeLabel>,
    ) -> Result<Vec<GlobalVertexId>, Apart<Infallible>> {
        Ok(sure(self.0.vertices(label)))
    }

    async fn sifted(
        &self,
        label: NodeLabel,
        bounds: &[Bounds],
    ) -> Result<Vec<GlobalVertexId>, Apart<Infallible>> {
        Ok(self.0.left_by(label, bounds))
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, Apart<Infallible>> {
        Ok(sure(self.0.listing(stretches)))
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Apart<Infallible>> {
        Ok(sure(self.0.paged(pages)))
    }
}

/// A [`Held`] of one part.
pub(crate) struct Gathered<'h> {
    held: &'h Held,
    /// How many questions took more than a little effort.
    strained: AtomicUsize,
}

impl<'h> Gathered<'h> {
    pub(crate) const fn new(held: &'h Held) -> Self {
        Self {
            held,
            strained: AtomicUsize::new(0),
        }
    }

    /// How many questions took more than a little effort.
    pub(super) fn strained(&self) -> usize {
        self.strained.load(Ordering::Relaxed)
    }
}

impl Graph for Gathered<'_> {
    type Error = Infallible;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Infallible> {
        self.held.read(asks).await
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Infallible> {
        self.held.records(records).await
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Infallible> {
        self.held.vertices(label).await
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, Infallible> {
        self.held.listing(stretches).await
    }

    async fn scored(&self, scorings: &[Scoring]) -> Result<Vec<Scored>, Infallible> {
        self.held.scored(scorings).await
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Infallible> {
        self.held.paged(pages).await
    }

    fn uuids(&self, uuids: Uuids, count: usize) -> Result<Vec<Uuid>, Infallible> {
        self.held.uuids(uuids, count)
    }
}

/// `question` as it comes over the wire.
fn received(question: &Question) -> Question {
    let sent = question.encode().unwrap();
    let received = Question::decode(&sent).unwrap();
    assert_eq!(&received, question, "it comes as it was sent");
    received
}

impl Parted for Gathered<'_> {
    async fn carry(&self, fragment: Fragment) -> Result<Carried, Infallible> {
        self.held.carry(fragment).await
    }

    /// Answers over the wire, with little effort if that is enough.
    async fn answer(&self, question: Question) -> Result<Option<Carried>, Infallible> {
        let shown = format!("{question:?}").to_lowercase();
        assert!(!shown.contains("text_score("), "no part tells: {shown}");
        let posed = Posed::new(received(&question)).unwrap();
        let mut told = posed.answer(&All(self.held), Effort::rows(FEW)).await;
        if matches!(told, Ok(Told::TooMuch)) {
            let _before = self.strained.fetch_add(1, Ordering::Relaxed);
            told = posed.answer(&All(self.held), Effort::ANY).await;
        }
        let Ok(told) = told;
        let Told::Answered(carried) = told else {
            return Ok(None);
        };
        let sent = carried.encode().unwrap();
        Ok(Some(Carried::decode(&sent).unwrap()))
    }
}

#[test]
fn a_hop_makes_no_row_that_the_edge_which_closes_the_circle_would_drop() {
    let node = |label| Node {
        labels: vec![label],
        properties: BTreeMap::new(),
    };
    let link = |from, to| Link {
        from,
        label: "LED",
        to,
    };
    let names = [
        Named::NodeLabel(name("First")),
        Named::NodeLabel(name("Other")),
        Named::EdgeLabel(name("LED")),
    ];
    let mut nodes = vec![node("First"), node("Other")];
    let mut links = vec![link(0, 1), link(2, 0)];
    for to in 2..30 {
        nodes.push(node("Other"));
        links.push(link(1, to));
    }
    let held = Held::new(&names, &nodes, &links);
    let all = Gathered::new(&held);
    let ask = |text| {
        let parsed = Parsed::gql(text).unwrap();
        let query = Query::new(&parsed, held.catalog(), &BTreeMap::new()).unwrap();
        let answered = async { query.spread(&all).await?.answer(held.catalog()).await };
        let answer = named(answered.now_or_never().unwrap().unwrap()).unwrap();
        (answer.rows().len(), all.strained())
    };
    for text in [
        "MATCH (a:First)-[:LED]->(b)-[:LED]->(c)-[:LED]->(a) RETURN c",
        "MATCH (a:First)-[:LED]->(b)-[e:LED]->(c)-[:LED]->(a) RETURN e",
    ] {
        assert_eq!(ask(text), (1, 0), "{text}");
    }
    // It is by much less that they are not too much.
    let open = "MATCH (a:First)-[:LED]->(b)-[:LED]->(c) RETURN c";
    assert_eq!(ask(open), (28, 1));
}

#[test]
fn whoever_does_not_see_all_is_answered_at_once_too() {
    let (held, _) = people();
    let parsed = Parsed::gql("MATCH (a)-[:KNOWS]->(b) RETURN b.name").unwrap();
    for allowed in [Allowed::default(), Allowed::to_read()] {
        let view = View::new(&allowed, held.catalog());
        let query = Query::new(&parsed, view.catalog(), &BTreeMap::new()).unwrap();
        let all = Gathered::new(&held);
        let viewed = Viewed::new(&view, &all);
        let found = query.spread(&viewed).now_or_never().unwrap();
        assert!(found.is_ok(), "whatever is there for them");
        assert_eq!(held.trips(), 0, "no rows went from part to part");
    }
}
