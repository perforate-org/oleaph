use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fmt;
use std::sync::Mutex;

use futures_util::FutureExt as _;
use lara_graph::{Direction, EdgeLabel, NodeId, NodeLabel};
use leaph_gql::Value;
use leaph_gql::value::uuid::Uuid;
use oleaph_codec::Order;
use oleaph_data::{PropertyId, Record, Value as _};
use oleaph_graph::{
    AnyProperty, AnyRead, Ask, Ends, FIRST_NAMED, Failure, Found, GlobalVertexId, GraphRead,
    Neighbors, PropertyValue, Refusal, Vgp,
};

use super::{Known, Met, View, Viewed};
use crate::catalog::index::entry::Stretch;
use crate::catalog::layout::Layouts;
use crate::catalog::mark::Mark;
use crate::catalog::name::Name;
use crate::catalog::numbers::Form;
use crate::catalog::permit::condition::{Comparison, Heading, Leg, Proviso, Test, Trail};
use crate::catalog::permit::writable::Act;
use crate::catalog::permit::{Allowed, Extent, Permit, Right, Selected};
use crate::catalog::table::alteration::tests::done;
use crate::catalog::table::preset::Uuids;
use crate::catalog::table::sequence::{Resume, Sequence};
use crate::catalog::{Catalog, Named};
use crate::run::Broken;
use crate::run::fault::Fault;
use crate::run::graph::{Counted, Distance, Graph, Listing, Page, Paged, RecordOf};
use crate::spread::apart::Apart;
use crate::spread::tallied::Tallied;

#[test]
fn a_vertex_is_hidden_unless_it_is_known_to_be_seen() {
    let name = Name::new("Person").unwrap();
    let person = [Named::NodeLabel(name.clone())];
    let catalog = Catalog::default().learn(&person).unwrap();
    let label = catalog.node_label(&name).unwrap();
    let permit = Permit::new(Selected::Nodes(name), Right::See);
    let allowed: Allowed = std::iter::once(permit).collect();
    let visible = catalog.visible(&allowed);

    let vertex = |bits| GlobalVertexId::from_bits(bits).unwrap();
    let vgp = vertex(1).vgp();
    let absent = Refusal::Failed {
        vgp,
        failure: Failure::Missing,
    };
    let declined = Refusal::Failed {
        vgp,
        failure: Failure::Declined,
    };
    let node = |carried| visible.node(&[carried], BTreeSet::new());
    let mut met = Met {
        nodes: BTreeMap::from([
            (vertex(1), Ok(node(label))),
            (vertex(2), Ok(node(NodeLabel::new(label.id() + 1)))),
            (vertex(3), Err(absent)),
            (vertex(4), Err(declined)),
        ]),
        ..Met::default()
    };
    let seen = [1, 2, 3, 4, 5].map(|bits| met.sees(&visible, vertex(bits)));
    assert_eq!(
        seen,
        [Ok(true), Ok(false), Ok(false), Err(declined), Ok(false)]
    );
}

#[test]
fn neighbours_are_read_to_be_counted_only_where_some_are_hidden() {
    let [person, knows] = ["Person", "KNOWS"].map(|text| Name::new(text).unwrap());
    let since = Name::new("since").unwrap();
    let named = [
        Named::NodeLabel(person.clone()),
        Named::EdgeLabel(knows.clone()),
        Named::Property(since.clone()),
    ];
    let catalog = Catalog::default().learn(&named).unwrap();
    let label = catalog.edge_label(&knows).unwrap();
    let vertex = GlobalVertexId::from_bits(1).unwrap();
    let out = Neighbors::new(vertex, label, Direction::Outgoing);
    let wanted = |seen: &[Selected]| {
        let permits = seen.iter().cloned();
        let permits = permits.map(|of| Permit::new(of, Right::See));
        super::wanted(&catalog.visible(&permits.collect()), GraphRead::Degree(out))
    };
    let late = Test::new(since, Comparison::Equal, &Value::Int64(1)).unwrap();
    let late = Proviso::new(vec![late], None).unwrap();
    let some = Permit::new(Selected::Edges(knows.clone()), Right::See).when(late);
    let some = [some.unwrap(), Permit::new(Selected::AllNodes, Right::See)];
    let some = catalog.visible(&some.into_iter().collect());
    let knows = Selected::Edges(knows);
    let count = Some(GraphRead::Degree(out));
    let each = Some(GraphRead::Neighbors(out));
    assert_eq!(wanted(&[Selected::AllNodes, knows.clone()]), count);
    assert_eq!(wanted(&[Selected::Nodes(person), knows]), each);
    assert_eq!(wanted(&[Selected::AllNodes]), None);
    let numbered = Form::Numbered.label(label).unwrap();
    let dated = Neighbors::new(vertex, numbered, Direction::Outgoing);
    let edges = Some(GraphRead::Edges(dated));
    for read in [GraphRead::Degree(dated), GraphRead::Neighbors(dated)] {
        assert_eq!(super::wanted(&some, read), edges, "each says whether it is");
    }
}

#[test]
fn a_few_rules_are_looked_at_before_the_labels_of_what_is_far() {
    let [person, knows, age] = ["Person", "KNOWS", "age"].map(|text| Name::new(text).unwrap());
    let named = [
        Named::NodeLabel(person.clone()),
        Named::EdgeLabel(knows.clone()),
        Named::Property(age.clone()),
    ];
    let catalog = Catalog::default().learn(&named).unwrap();
    let is = |of| Test::new(age.clone(), Comparison::Equal, &Value::Int64(of)).unwrap();
    let see = |when| {
        let permit = Permit::new(Selected::Nodes(person.clone()), Right::See);
        permit.when(when).unwrap()
    };
    let likely = |permits: Vec<Permit>, distance| {
        let visible = catalog.visible(&permits.into_iter().collect());
        super::likely(&visible, distance).len()
    };
    let own = |count| -> Vec<_> {
        let each = (0..count).map(|of| Proviso::new(vec![is(of)], None).unwrap());
        each.map(see).collect()
    };
    assert_eq!(
        [1, 4, 5].map(|count| likely(own(count), Distance::Far)),
        [1, 4, 0]
    );
    assert_eq!(likely(own(1), Distance::Near), 0, "labels cost nothing");
    let leg = Leg {
        edge: knows,
        heading: Heading::Onward,
        to: person.clone(),
    };
    let trail = Trail::new(vec![leg], vec![is(0)]).unwrap();
    let led = see(Proviso::new(Vec::new(), Some(trail)).unwrap());
    let all = own(1).into_iter().chain([led]).collect();
    assert_eq!(
        likely(all, Distance::Far),
        1,
        "where edges lead takes longer"
    );
}

/// Where the graph keeps properties of vertices, the first of them that of a
/// program.
const COLUMNS: [AnyProperty; 4] = [
    AnyProperty::new(1),
    AnyProperty::new(FIRST_NAMED),
    AnyProperty::new(FIRST_NAMED + 1),
    AnyProperty::new(FIRST_NAMED + 2),
];

/// The properties of a record, the first of which has a name.
const NAMED: [PropertyId; 2] = [
    PropertyId::new(FIRST_NAMED),
    PropertyId::new(FIRST_NAMED + 1),
];

/// A person, 1, who knows another, 2, and a spy, 3, who knows them too. All
/// have 7 in each of [`COLUMNS`] and of what is [`NAMED`].
#[derive(Debug)]
struct Ring {
    spy: NodeLabel,
    person: NodeLabel,
    knows: [Ends; 3],
}

impl Ring {
    /// What `read` finds here.
    fn find(&self, read: GraphRead) -> Found {
        let [person, _, spy] = self.knows;
        let others = || vec![person.to(), spy.to()];
        match read {
            GraphRead::Neighbors(_) => Found::Neighbors(others()),
            GraphRead::Edges(_) => {
                Found::Edges(others().into_iter().map(|other| (other, None)).collect())
            }
            GraphRead::Degree(_) => Found::Degree(2),
            GraphRead::Between(_) => Found::Between(vec![None]),
            GraphRead::Property(..) => Found::Property(PropertyValue::of(&7_u64).ok()),
            GraphRead::Properties(_) => {
                let value = PropertyValue::of(&7_u64).unwrap();
                Found::Properties(COLUMNS.map(|column| (column, value)).to_vec())
            }
            GraphRead::Labels(vertex) => {
                let label = if vertex == spy.to() {
                    self.spy
                } else {
                    self.person
                };
                Found::Labels(vec![label])
            }
            GraphRead::Incident(_, most) => {
                let edges = self.knows.into_iter();
                Found::Incident(edges.take(usize::try_from(most).unwrap()).collect())
            }
            GraphRead::Room(_) | _ => Found::nothing(&read),
        }
    }
}

impl Graph for Ring {
    type Error = Infallible;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Infallible> {
        let found = asks.iter().map(|ask| self.find(ask.read()));
        Ok(found.map(|found| Ok(A::found(found).unwrap())).collect())
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Infallible> {
        let record = Record::of(NAMED.map(|property| (property, vec![7]))).unwrap();
        Ok(vec![Some(record.to_bytes()); records.len()])
    }

    async fn vertices(&self, _: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Infallible> {
        Ok(Vec::new())
    }

    async fn listing(&self, _: &[Stretch]) -> Result<Listing, Infallible> {
        Ok(Listing {
            mark: Mark::default(),
            entries: Vec::new(),
        })
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Infallible> {
        let page = |page: &Page| Paged {
            mark: Mark::default(),
            entries: vec![(Vec::new(), Vec::new()); usize::try_from(page.most).unwrap()],
        };
        Ok(pages.iter().map(page).collect())
    }

    async fn numbers(&self, _: Sequence, count: usize) -> Result<Counted<Vec<i64>>, Infallible> {
        Ok(Counted::Done((40..).take(count).collect()))
    }

    async fn reached(&self, _: Sequence) -> Result<Option<i64>, Infallible> {
        Ok(Some(39))
    }

    fn uuids(&self, _: Uuids, count: usize) -> Result<Vec<Uuid>, Infallible> {
        Ok(vec![Uuid::from_bytes([7; 16]); count])
    }
}

/// Reads that no query of today makes are answered as if what is hidden were
/// gone, too.
#[test]
fn every_read_leaves_out_what_is_hidden() {
    let [person, spy, knows, name] =
        ["person", "Spy", "KNOWS", "name"].map(|text| Name::new(text).unwrap());
    let named = [
        Named::NodeLabel(person.clone()),
        Named::NodeLabel(spy.clone()),
        Named::EdgeLabel(knows.clone()),
        Named::Property(name.clone()),
    ];
    let catalog = Catalog::default().learn(&named).unwrap();
    let inline = "CREATE TABLE person (name INT STORAGE INLINE, secret INT STORAGE INLINE)";
    let (catalog, _) = done(&catalog, inline);
    let label = catalog.edge_label(&knows).unwrap();
    let [person_label, spy_label] = [&person, &spy].map(|of| catalog.node_label(of).unwrap());
    let vertex = |bits| GlobalVertexId::from_bits(bits).unwrap();
    let [one, two, three] = [1, 2, 3].map(vertex);
    let ends = |from, to| Ends::new(from, label, to);
    let ring = Ring {
        spy: spy_label,
        person: person_label,
        knows: [ends(one, two), ends(three, one), ends(one, three)],
    };

    let see = |of| Permit::new(of, Right::See);
    let permits = [
        see(Selected::Nodes(person.clone())),
        Permit::new(
            Selected::Nodes(person),
            Right::Read(Extent::Property(name.clone())),
        ),
        see(Selected::Edges(knows)),
    ];
    let view = View::new(&permits.into_iter().collect(), &catalog);
    let viewed = Viewed::new(&view, &ring);
    let find = |read| {
        let found = viewed.read(&[AnyRead::new(read)]).now_or_never().unwrap();
        found.unwrap().remove(0)
    };

    let of = Neighbors::new(one, label, Direction::Outgoing);
    let [own, seen, secret, newer] = COLUMNS;
    let value = PropertyValue::of(&7_u64).unwrap();
    for (read, found) in [
        (GraphRead::Neighbors(of), Found::Neighbors(vec![two])),
        (GraphRead::Edges(of), Found::Edges(vec![(two, None)])),
        (GraphRead::Degree(of), Found::Degree(1)),
        (
            GraphRead::Between(ends(one, two)),
            Found::Between(vec![None]),
        ),
        (GraphRead::Between(ends(one, three)), Found::Between(vec![])),
        (GraphRead::Labels(one), Found::Labels(vec![person_label])),
        (
            GraphRead::Incident(one, 1),
            Found::Incident(vec![ends(one, two)]),
        ),
        (
            GraphRead::Incident(one, 9),
            Found::Incident(vec![ends(one, two)]),
        ),
        (GraphRead::Property(one, seen), Found::Property(Some(value))),
        (GraphRead::Property(one, secret), Found::Property(None)),
        (GraphRead::Property(one, own), Found::Property(None)),
        // Of what lies in a column that the catalog lacks, whoever reads it
        // is told, and learns a newer one.
        (
            GraphRead::Properties(one),
            Found::Properties(vec![(seen, value), (newer, value)]),
        ),
    ] {
        assert_eq!(find(read), Ok(found), "{read:?}");
    }
    let gone = Refusal::Failed {
        vgp: three.vgp(),
        failure: Failure::Missing,
    };
    for read in [
        GraphRead::Labels(three),
        GraphRead::Incident(three, 9),
        GraphRead::Between(ends(three, one)),
        GraphRead::Property(three, seen),
        GraphRead::Properties(three),
    ] {
        assert_eq!(find(read), Err(gone), "{read:?}");
    }

    let [readable, _] = NAMED;
    assert_eq!(catalog.property(&name), Some(readable));
    let shown = Record::of([(readable, vec![7])]).unwrap().to_bytes();
    let asked = [one, three].map(RecordOf::vertex);
    let records = viewed.records(&asked).now_or_never().unwrap();
    assert_eq!(records, Ok(vec![Some(shown), None]));
    let within = viewed.records_within(&asked, 99).now_or_never().unwrap();
    assert_eq!(within.map(Option::unwrap), records);
}

#[test]
fn a_page_of_an_index_of_edges_tells_nothing_and_not_to_go_by_it() {
    let one = GlobalVertexId::from_bits(1).unwrap();
    let catalog = Catalog::default();
    let view = View::new(&Allowed::default(), &catalog);
    let ring = Ring {
        spy: NodeLabel::new(1),
        person: NodeLabel::new(1),
        knows: [Ends::new(one, EdgeLabel::new(1), one); 3],
    };
    let viewed = Viewed::new(&view, &ring);
    let page = Page {
        partition: one.vgp(),
        stretch: Stretch {
            start: vec![1],
            end: vec![2],
        },
        order: Order::Ascending,
        most: 9,
    };
    let mark = view.catalog().mark();
    let pages = [page.clone(), Page::nothing(one.vgp()), page];
    let told = viewed.paged(&pages).now_or_never().unwrap().unwrap();
    assert!(told.iter().all(|paged| paged.entries.is_empty()));
    let of_use: Vec<_> = told.iter().map(|paged| paged.mark == mark).collect();
    assert_eq!(of_use, [false, true, false], "a mark alone tells nothing");
    let alone = [Page::nothing(one.vgp())];
    let alone = viewed.paged(&alone);
    assert_eq!(alone.now_or_never().unwrap().unwrap()[0].mark, mark);
}

#[test]
fn what_nobody_else_has_is_of_the_graph() {
    let one = GlobalVertexId::from_bits(1).unwrap();
    let serial = "CREATE TABLE t (no SERIAL)";
    let (catalog, rows) = done(&Catalog::default(), serial);
    let columns = catalog.table(rows).unwrap().columns();
    let sequence = columns[0].sequence(rows).unwrap();
    let ring = Ring {
        spy: NodeLabel::new(1),
        person: NodeLabel::new(1),
        knows: [Ends::new(one, EdgeLabel::new(1), one); 3],
    };
    let made = Permit::new(Selected::AllNodes, Right::Create(Extent::All));
    let made: Allowed = std::iter::once(made).collect();
    let writable = catalog.writable(&made, &[]);
    let forbidden = |viewed: &Viewed<'_, Ring>, act: Act| {
        let why = viewed.sure().unwrap_err();
        assert!(matches!(why, Broken::Fault(Fault::Forbidden(of)) if of == act));
    };
    let view = View::of(&made, &catalog, Some(&writable));
    let viewed = Viewed::new(&view, &ring);
    let numbers = viewed.numbers(sequence, 2).now_or_never().unwrap();
    assert_eq!(numbers, Ok(Counted::Done(vec![40, 41])));
    let last = viewed.reached(sequence).now_or_never().unwrap();
    assert_eq!(last, Ok(Some(39)));
    assert!(viewed.sure().is_ok());
    let set = viewed.resume(sequence, 7, Resume::After).now_or_never();
    assert_eq!(set.unwrap(), Ok(Counted::Gone));
    forbidden(&viewed, Act::Update);

    let reader = View::new(&made, &catalog);
    let read = Viewed::new(&reader, &ring);
    let none = read.numbers(sequence, 2).now_or_never().unwrap();
    assert_eq!(none, Ok(Counted::Gone));
    forbidden(&read, Act::Create);
    let uuid = Uuid::from_bytes([7; 16]);
    assert_eq!(viewed.uuids(Uuids::Random, 1), Ok(vec![uuid]));
}

/// Partition 1 of a graph. Of what lies in 2 it says that it is elsewhere,
/// and 3 cannot be read.
#[derive(Debug, Default)]
struct Corner {
    /// How many vertices each read was of.
    asked: Mutex<Vec<usize>>,
}

impl Corner {
    fn asked(&self) -> Vec<usize> {
        self.asked.lock().unwrap().clone()
    }
}

impl Graph for Corner {
    type Error = Apart<fmt::Error>;

    fn has(&self, vgp: Vgp) -> bool {
        vgp.get() == 1
    }

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Self::Error> {
        self.asked.lock().unwrap().push(asks.len());
        let found = asks.iter().map(|ask| match ask.read().vgp().get() {
            1 => Ok(Ok(A::found(Found::Labels(Vec::new())).unwrap())),
            2 => Err(Apart::Elsewhere(ask.read().vgp())),
            _ => Err(Apart::Unread(fmt::Error)),
        });
        found.collect()
    }

    async fn records(&self, _: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Self::Error> {
        Err(Apart::Everywhere)
    }

    async fn vertices(&self, _: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Self::Error> {
        Err(Apart::Everywhere)
    }

    async fn listing(&self, _: &[Stretch]) -> Result<Listing, Self::Error> {
        Err(Apart::Everywhere)
    }

    async fn paged(&self, _: &[Page]) -> Result<Vec<Paged>, Self::Error> {
        Err(Apart::Everywhere)
    }
}

/// What `look` comes to in a [`Corner`] where nothing is seen, and how many
/// vertices each read there was of.
fn looked(looks: &[&[u32]]) -> (Vec<bool>, Vec<usize>) {
    let visible = Catalog::default().visible(&Allowed::default());
    let corner = Corner::default();
    let known = Known::new(Mark::default(), Layouts::default());
    let viewed = Viewed::part(&visible, &known, &corner);
    let vertex = |vgp: &u32| GlobalVertexId::new(Vgp::new(*vgp), NodeId::new(0));
    let looked = looks.iter().map(|partitions| {
        let vertices = partitions.iter().map(vertex).collect();
        viewed.look(vertices).now_or_never().unwrap().is_ok()
    });
    (looked.collect(), corner.asked())
}

#[test]
fn a_vertex_is_looked_at_once_wherever_it_lies() {
    let once = (vec![true], vec![2, 1, 1]);
    assert_eq!(looked(&[&[1, 2]]), once);
    let (_, asked) = once;
    assert_eq!(looked(&[&[1, 2], &[2, 1]]), (vec![true; 2], asked));
}

#[test]
fn a_partition_that_cannot_be_read_does_not_pass_for_one_elsewhere() {
    assert_eq!(looked(&[&[3]]), (vec![false], vec![1]));
    assert_eq!(looked(&[&[2, 3]]), (vec![false], vec![2, 1, 1]));
}

#[test]
fn a_part_lists_no_index_and_says_not_to_go_by_it() {
    let visible = Catalog::default().visible(&Allowed::default());
    let corner = Corner::default();
    let known = Known::new(Mark::default(), Layouts::default());
    let viewed = Viewed::part(&visible, &known, &corner);
    let listing = viewed.listing(&[Stretch::default()]).now_or_never();
    let listing = listing.unwrap().unwrap();
    assert_eq!(listing.entries, [Vec::new()]);
    assert_ne!(listing.mark, Mark::default());
}

#[test]
fn what_is_seen_or_counted_of_a_part_has_the_partitions_of_the_part() {
    let visible = Catalog::default().visible(&Allowed::default());
    let corner = Corner::default();
    let known = Known::new(Mark::default(), Layouts::default());
    let viewed = Viewed::part(&visible, &known, &corner);
    assert_eq!([1, 2].map(|vgp| viewed.has(Vgp::new(vgp))), [true, false]);
    let tallied = Tallied::new(&corner);
    assert_eq!([1, 2].map(|vgp| tallied.has(Vgp::new(vgp))), [true, false]);
}
