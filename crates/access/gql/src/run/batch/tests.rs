use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::iter;
use std::sync::{Arc, Mutex};

use futures_util::FutureExt as _;
use lara_graph::{NodeId, NodeLabel};
use leaph_gql::Value;
use oleaph_data::{Record, Value as _};
use oleaph_graph::{
    Applied, Ask, Change, Ends, GlobalVertexId, GraphRead, Partitions, Refusal, SharedMemory, Vgp,
};

use super::column::{Beside, Column};
use super::{Batch, Effort, Inner, Once, Taking, batched};
use crate::catalog::index::entry::Stretch;
use crate::catalog::mark::Mark;
use crate::catalog::name::Name;
use crate::catalog::table::alteration::tests::done;
use crate::catalog::{Catalog, Named};
use crate::parsed::Parsed;
use crate::plan::lower::{Ending, Lowered, Purpose};
use crate::plan::{Slot, Step};
use crate::row::{Held, Row};
use crate::run::facts::gathered::weight::Weigh as _;
use crate::run::graph::{Distance, Graph, Listing, Page, Paged, RecordOf};
use crate::run::{Broken, Run};

const HERE: Vgp = Vgp::new(1);

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

/// What a [`Small`] was asked for.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Asked {
    /// Whose neighbors, or how many these are, how many together each time.
    neighbors: Vec<usize>,
    /// How many records together each time.
    records: Vec<usize>,
}

/// A graph at hand, of people who know one another.
struct Small {
    partitions: Partitions<SharedMemory>,
    records: BTreeMap<RecordOf, Vec<u8>>,
    catalog: Catalog,
    asked: Mutex<Asked>,
    /// What its partition was changed by last.
    mark: Mark,
}

impl Small {
    /// People whose `x` is each of `held`, those of every other also called
    /// `Odd`, who know those at the other places in `known`.
    fn of(held: &[i64], known: &[(usize, usize)]) -> Self {
        let names = [
            Named::NodeLabel(name("P")),
            Named::NodeLabel(name("Odd")),
            Named::EdgeLabel(name("K")),
            Named::Property(name("x")),
        ];
        let catalog = Catalog::default().learn(&names).unwrap();
        let mut partitions = Partitions::default();
        partitions.hold(HERE).unwrap();
        let mut records = BTreeMap::new();
        let x = catalog.property(&name("x")).unwrap();
        let mut people = Vec::new();
        for (place, number) in held.iter().enumerate() {
            let odd = (place % 2 == 1).then_some("Odd");
            let labels = iter::once("P").chain(odd);
            let labels = labels.map(|label| catalog.node_label(&name(label)).unwrap());
            let labels = labels.collect();
            let added = partitions.apply(&Change::AddNode { vgp: HERE, labels });
            let Applied::Added(vertex) = added.unwrap() else {
                panic!("a node is added")
            };
            let field = (x, Value::Int64(*number).to_binary_bytes().unwrap());
            let record = Record::of([field]).unwrap().to_bytes();
            let _none = records.insert(RecordOf::vertex(vertex), record);
            people.push(vertex);
        }
        let edge = catalog.edge_label(&name("K")).unwrap();
        for (from, to) in known {
            let ends = Ends::new(people[*from], edge, people[*to]);
            let _linked = partitions.apply(&Change::AddEdge(ends)).unwrap();
        }
        Self {
            partitions,
            records,
            catalog,
            asked: Mutex::default(),
            mark: Mark::default(),
        }
    }

    /// Few people, one of whom nobody knows, one who knows themself, and two
    /// who know each other twice.
    fn few() -> Self {
        let known = [
            (0, 1),
            (0, 2),
            (1, 2),
            (2, 0),
            (2, 3),
            (3, 3),
            (3, 4),
            (3, 4),
        ];
        Self::of(&[5, 3, 5, 1, 4, 2], &known)
    }

    fn lowered(&self, text: &str) -> Lowered {
        let parsed = Parsed::gql(text).unwrap();
        let read = Purpose::Read(Ending::Result);
        let (lowered, _) = parsed
            .answered(read, &self.catalog, &BTreeMap::new())
            .unwrap();
        lowered
    }

    /// What was asked for since this was last told.
    fn told(&self) -> Asked {
        std::mem::take(&mut self.asked.lock().unwrap())
    }

    /// How many rows `text` comes to for no more than `effort`.
    fn rows(&self, text: &str, effort: &Effort) -> Result<usize, Broken<Infallible>> {
        let lowered = self.lowered(text);
        let mut run = Run::new(self, lowered.layouts.clone());
        let began = vec![Row::default()];
        let rows = batched(&mut run, &lowered.plan.steps, began, effort);
        rows.now_or_never().unwrap().map(|rows| rows.len())
    }
}

impl Graph for Small {
    type Error = Infallible;

    const DISTANCE: Distance = Distance::Near;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Infallible> {
        let first = asks.first().map(|ask| ask.read());
        if let Some(GraphRead::Neighbors(_) | GraphRead::Degree(_)) = first {
            self.asked.lock().unwrap().neighbors.push(asks.len());
        }
        let found = asks.iter().map(|ask| {
            let found = self.partitions.read(&ask.read())?;
            Ok(A::found(found).unwrap())
        });
        Ok(found.collect())
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Infallible> {
        self.asked.lock().unwrap().records.push(records.len());
        let held = records.iter().map(|of| self.records.get(of).cloned());
        Ok(held.collect())
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Infallible> {
        let all = self.records.keys().map(RecordOf::beside);
        let carries = |vertex: &GlobalVertexId| {
            label.is_none_or(|label| {
                let labels = self.labeled(&[*vertex], label).now_or_never().unwrap();
                labels == Ok(Some(vec![true]))
            })
        };
        Ok(all.filter(carries).collect())
    }

    async fn listing(&self, _: &[Stretch]) -> Result<Listing, Infallible> {
        Ok(Listing {
            mark: Mark::default(),
            entries: Vec::new(),
        })
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Infallible> {
        let nothing = pages.iter().map(|_| Paged {
            mark: self.mark,
            entries: Vec::new(),
        });
        Ok(nothing.collect())
    }
}

/// What each of `rows` holds, up to the last place with anything.
fn held(rows: Vec<Row>) -> Vec<Vec<Held>> {
    let held = rows.into_iter().map(|row| {
        let mut places: Vec<_> = row.into_iter().collect();
        while places.pop_if(|last| *last == Held::NOTHING).is_some() {}
        places
    });
    held.collect()
}

/// `rows` in an order that tells nothing.
fn sorted(rows: &[Vec<Held>]) -> Vec<String> {
    let mut rows: Vec<_> = rows.iter().map(|row| format!("{row:?}")).collect();
    rows.sort_unstable();
    rows
}

#[test]
fn each_step_makes_of_all_rows_at_once_what_it_makes_of_each() {
    let small = Small::few();
    for text in [
        "MATCH (a:P)-[:K]->(b)-[:K]->(c) RETURN a.x, c.x",
        "MATCH (a:P)-[e:K]->(b)<-[f:K]-(c) RETURN a.x, e, f",
        "MATCH (a:P)-[:K]-(b) RETURN a.x, b.x",
        "MATCH (a:P)-[:K]->(b)-[:K]->(c)-[:K]->(a) RETURN a.x, b.x, c.x",
        "MATCH (a:P)-[e:K]->(b)-[:K]->(c)-[:K]->(a) RETURN a.x, e, ELEMENT_ID(b)",
        "MATCH (a:P)-[:K]->(b:Odd) RETURN a.x + b.x AS sum",
        "MATCH (a:P)-[:K]->(b) WHERE b.x > 2 AND a.x <> b.x RETURN b.x",
        "MATCH (a:P)-[:K]->(b) LET y = a.x * 2 RETURN y, b.x",
        "MATCH (a:P)-[:K]->(b) RETURN DISTINCT b.x",
        "MATCH (a:P)-[:K]->(b) RETURN DISTINCT b",
        "MATCH (a:P)-[:K]->(b) RETURN b.x AS x ORDER BY x DESC, a.x LIMIT 3",
        "MATCH (a:P)-[:K]->(b) RETURN b.x AS x ORDER BY x OFFSET 2 LIMIT 3",
        "MATCH (a:P)-[:K]->(b) RETURN count(*) AS all, count(b.x) AS some, sum(b.x) AS sum",
        "MATCH (a:P)-[:K]->(b) RETURN count(DISTINCT b) AS nodes, count(DISTINCT b.x) AS xs",
        "MATCH (a:P)-[:K]->(b) LET x = a.x RETURN x, count(*) AS all, max(b.x) AS most GROUP BY x",
        "MATCH (a:P)-[:K]->(b) LET x = a.x RETURN x, count(DISTINCT b) AS nodes GROUP BY x",
        "MATCH (a:P)-[:K]->(b) LET x = a.x RETURN x, count(DISTINCT b.x) AS xs GROUP BY x",
        "MATCH (a:P)-[:K]->(b)-[:K]->(c)-[:K]->(d) RETURN count(*) AS all",
        "MATCH (a:P)-[:K]->(b)-[:K]->(c) LET x = b.x RETURN x, count(*) AS all, sum(b.x) AS sum GROUP BY x",
    ] {
        let lowered = small.lowered(text);
        let mut run = Run::new(&small, lowered.layouts.clone());
        let began = vec![Row::default()];
        let mut rows = began.clone();
        let mut ahead = &lowered.plan.steps[..];
        while let [step, after @ ..] = ahead {
            let batch = Batch::of(rows.clone());
            let at_once = Taking(&mut run).step(ahead, &batch).now_or_never().unwrap();
            let Ok(Some(at_once)) = at_once else {
                panic!("{step:?} of {text} is not taken at once")
            };
            let mut alone = Run::new(&small, lowered.layouts.clone());
            let each = alone.step(ahead, Cow::Owned(rows), &began, &Inner(&Effort::ANY));
            let each = each.now_or_never().unwrap().unwrap();
            let (at_once, one_by_one) = (held(at_once.into_rows()), held(each.clone()));
            if matches!(step, Step::Sort(_)) {
                assert_eq!(at_once, one_by_one, "{step:?} of {text}");
            } else {
                assert_eq!(sorted(&at_once), sorted(&one_by_one), "{step:?} of {text}");
            }
            rows = each;
            ahead = after;
        }
    }
}

#[test]
fn a_query_takes_no_more_than_the_rows_it_may() {
    let small = Small::few();
    // Of each step, the rows it takes and those it makes.
    let text = "MATCH (a:P) WHERE a.x > 2 RETURN a.x";
    let enough = (0..100).find(|most| small.rows(text, &Effort::rows(*most)).is_ok());
    assert_eq!(enough, Some((1 + 6) + (6 + 4) + (4 + 4)));
    let far = "MATCH (a:P)-[:K]->{1,3}(b) RETURN b";
    assert!(small.rows(far, &Effort::ANY).unwrap() > 8);
    let told = small.rows(far, &Effort::rows(1 << 20));
    assert!(matches!(told, Err(Broken::TooMuch)), "{told:?}");
}

#[test]
fn what_is_of_a_vertex_is_read_once_for_all_its_rows() {
    let small = Small::few();
    // An edge goes by one of three numbers.
    for (text, neighbors, records) in [
        (
            "MATCH (a:P)-[:K]->(b) WHERE b.x > 2 RETURN a",
            vec![6; 3],
            vec![5],
        ),
        (
            "MATCH (a:P)-[:K]->(b) RETURN DISTINCT b.x",
            vec![6; 3],
            vec![5],
        ),
        (
            "MATCH (a:P)-[:K]->(b)-[:K]->(c) RETURN b, c",
            [vec![6; 3], vec![5; 3]].concat(),
            vec![],
        ),
        // Few lead back to where they came from, which is looked at first.
        (
            "MATCH (a:P)-[:K]->(b)-[:K]->(c)-[:K]->(a) RETURN b",
            vec![6, 5, 4, 4, 4, 4, 4, 4],
            vec![],
        ),
        // Also where no edge is told from another.
        (
            "MATCH (a:P)-[:K]->(b) MATCH (b)-[:K]->(c) MATCH (c)-[:K]->(a) RETURN b",
            [vec![6; 3], vec![5; 3], vec![4; 6]].concat(),
            vec![],
        ),
        // Who knows nobody is not asked for them again, alone.
        (
            "MATCH (a:P)-[:K]->(b) WHERE a.x = 4 RETURN b",
            vec![1; 3],
            vec![6],
        ),
        (
            "MATCH (a:P)-[e:K]->(b) WHERE a.x = 4 RETURN e",
            vec![1],
            vec![6],
        ),
        (
            "MATCH (a:P)-[:K]->() WHERE a.x = 4 RETURN count(*) AS all",
            vec![1; 3],
            vec![6],
        ),
    ] {
        let _before = small.told();
        let _rows = small.rows(text, &Effort::ANY).unwrap();
        assert_eq!(small.told(), Asked { neighbors, records }, "{text}");
    }
}

#[test]
fn who_leads_to_many_places_is_worth_a_look_at_as_many_that_lead_back() {
    // The first knows one, who knows all others, who know the first.
    let others = 2..40;
    let known = others.flat_map(|other| [(1, other), (other, 0)]);
    let known: Vec<_> = iter::once((0, 1)).chain(known).collect();
    let numbers: Vec<_> = (0..40).collect();
    let small = Small::of(&numbers, &known);
    let ways = "(a:P)-[:K]->(b) MATCH (b)-[:K]->(c) MATCH (c)-[:K]->(a)";
    let text = format!("MATCH {ways} WHERE a.x = 0 RETURN b");
    assert_eq!(small.rows(&text, &Effort::ANY).unwrap(), 38);
    // Three of them for who leads back, none for each place after.
    assert_eq!(small.told().neighbors, [1; 12]);
}

#[test]
fn rows_of_which_a_vertex_is_read_are_one_for_each() {
    let vertices = |of: &[u32]| {
        let each = of
            .iter()
            .map(|id| GlobalVertexId::new(HERE, NodeId::new(*id)));
        Column::Nodes(each.collect::<Vec<_>>().into())
    };
    let few = |of: &[u32]| {
        let mut rows = Batch::empty(of.len());
        rows.put(Slot::FIRST, vertices(of));
        let once = Once::reading(&rows, &BTreeSet::from([Slot::FIRST]));
        Once::few(once.as_ref(), &rows).len()
    };
    assert_eq!([few(&[3, 1, 3, 3]), few(&[3, 1])], [2, 2]);
}

#[test]
fn who_is_led_nowhere_learns_of_newer_numbers() {
    let mut small = Small::few();
    let person = "CREATE TABLE person (id INTEGER)";
    let met = "CREATE EDGE TABLE met (FROM person TO person, at BIGINT STORAGE INLINE)";
    let (people, _) = done(&small.catalog, person);
    (small.catalog, _) = done(&people, met);
    small.mark = small.catalog.mark();
    assert_ne!(small.mark, Mark::default());
    for text in [
        "MATCH (a)-[:met]->(b) RETURN b",
        "MATCH (a)-[e:met]->(b) RETURN e",
        "MATCH (a)-[:met]->() RETURN count(*) AS all",
    ] {
        let lowered = small.lowered(text);
        let mut run = Run::new(&small, lowered.layouts.clone());
        let began = vec![Row::default()];
        let rows = batched(&mut run, &lowered.plan.steps, began, &Effort::ANY);
        let _rows = rows.now_or_never().unwrap().unwrap();
        assert_eq!(run.mark(), Some(small.mark), "{text}");
    }
}

#[test]
fn rows_weigh_what_each_of_their_columns_does() {
    let vertices = [1, 2, 1].map(|bits| GlobalVertexId::from_bits(bits).unwrap());
    let nodes = Arc::new(Column::Nodes(vertices.to_vec().into()));
    let text = Held::from(Value::from("x".repeat(1000)));
    let long = text.weight();
    let columns = [
        (Arc::clone(&nodes), 3 * size_of::<GlobalVertexId>()),
        (Arc::new(Column::Counts(vec![7; 3])), 3 * size_of::<u64>()),
        (Arc::new(Column::Mixed(vec![text; 3])), 3 * long),
    ];
    let every = [0, 1, 2];
    let mut all = Batch::empty(3);
    let (mut slot, mut sum) = (Slot::FIRST, 0);
    for (column, weight) in columns {
        let mut one = Batch::empty(3);
        one.put(Slot::FIRST, Arc::clone(&column));
        assert_eq!([one.weight(), one.weight_at(&every)], [weight; 2]);
        assert_eq!(3 * one.weight_at(&[1]), weight);
        // Once for each vertex, and for each row when they are taken apart.
        let each = Arc::new(column.at(&[0, 1]));
        let nodes = Arc::clone(&nodes);
        one.put(Slot::FIRST, Column::Beside(Beside { nodes, each }));
        assert_eq!(
            [3 * one.weight(), one.weight_at(&every)],
            [2 * weight, weight]
        );
        all.put(slot, column);
        (slot, sum) = (slot.next(), sum + weight);
    }
    assert_eq!([all.weight(), all.weight_at(&every)], [sum; 2]);
}
