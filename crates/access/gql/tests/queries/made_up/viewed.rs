//! What is hidden from someone is as if it were not there: their queries are
//! answered as over a graph that never had it.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_gql::{
    Allowed, Comparison, Extent, Heading, Leg, Name, Named, Permit, Proviso, Right, Selected,
    Sharing, Test, Text, Trail, Value, View, numbered,
};
use proptest::collection::vec;
use proptest::prelude::*;

use crate::graph::{Failed, Held, Link, Node, name};
use crate::made_up::model::{Asked, Drawing, Spot};
use crate::made_up::{
    EDGE_LABELS, MOST_MATCHES, NODE_LABELS, drawings, held, held_as, queries, table,
};

mod fenced;
mod nearest;
mod provided;
mod worded;
mod written;

fn nodes(label: &str) -> Selected {
    Selected::Nodes(name(label))
}

fn edges(label: &str) -> Selected {
    Selected::Edges(name(label))
}

const fn see(of: Selected) -> Permit {
    Permit::new(of, Right::See)
}

fn read(of: Selected, property: &str) -> Permit {
    Permit::new(of, Right::Read(Extent::Property(name(property))))
}

const fn read_all(of: Selected) -> Permit {
    Permit::new(of, Right::Read(Extent::All))
}

fn gql(held: &Held, allowed: &[Permit], text: &str) -> Vec<Vec<Value>> {
    let allowed = allowed.iter().cloned().collect();
    let answer = held.seen(&allowed, &Text::gql(text), &BTreeMap::new());
    let apart = held.seen_apart(&allowed, &Text::gql(text), &BTreeMap::new());
    let rows = answer.unwrap().rows().to_vec();
    let sorted = |told: &[Vec<Value>]| {
        let mut told: Vec<_> = told.iter().map(|row| format!("{row:?}")).collect();
        told.sort_unstable();
        told
    };
    assert_eq!(sorted(apart.unwrap().rows()), sorted(&rows), "{text}");
    rows
}

fn sql(held: &Held, allowed: &[Permit], text: &str) -> Result<Vec<Vec<Value>>, Failed> {
    let allowed = allowed.iter().cloned().collect();
    let answer = held.seen(&allowed, &Text::sql(text), &numbered([]))?;
    Ok(answer.rows().to_vec())
}

/// That the `x` of a node compares so with a number.
type OfX = (Comparison, i64);

/// The label of each edge to take, which way, and of what it leads to.
type Legs = Vec<(&'static str, Heading, &'static str)>;

/// A permit of what carries a label where its `x` is so, and where edges lead
/// to another whose `x` is.
#[derive(Debug, Clone)]
struct Conditional {
    label: &'static str,
    right: Right,
    own: Option<OfX>,
    trail: Option<(Legs, OfX)>,
}

fn is_so(spot: &Spot, (comparison, than): OfX) -> bool {
    spot.x.is_some_and(|x| match comparison {
        Comparison::Equal => x == than,
        Comparison::Unequal => x != than,
        Comparison::Less => x < than,
        Comparison::AtMost => x <= than,
        Comparison::More => x > than,
        Comparison::AtLeast => x >= than,
    })
}

impl Conditional {
    fn permit(&self) -> Permit {
        let test = |(comparison, x)| Test::new(name("x"), comparison, &Value::Int64(x)).unwrap();
        let trail = self.trail.as_ref().map(|(legs, last)| {
            let legs = legs.iter().map(|(edge, heading, to)| Leg {
                edge: name(edge),
                heading: *heading,
                to: name(to),
            });
            Trail::new(legs.collect(), vec![test(*last)]).unwrap()
        });
        let when = Proviso::new(self.own.map(test).into_iter().collect(), trail);
        let permit = Permit::new(nodes(self.label), self.right.clone());
        permit.when(when.unwrap()).unwrap()
    }

    /// Whether it is of the node of `drawing` at `place`, whatever anyone sees.
    fn is_of(&self, drawing: &Drawing, place: usize) -> bool {
        let spot = |of: usize| &drawing.spots[of];
        let leads = |(legs, last): &(Legs, OfX)| {
            let mut there = BTreeSet::from([place]);
            for (edge, heading, label) in legs {
                let along = drawing.lines.iter().filter(|(_, of, _)| of == edge);
                let ends = along.flat_map(|(from, _, to)| match heading {
                    Heading::Onward => vec![(*from, *to)],
                    Heading::Backward => vec![(*to, *from)],
                    Heading::Either => vec![(*from, *to), (*to, *from)],
                });
                let next = ends.filter(|(_, end)| spot(*end).labels.contains(label));
                let next = next.filter(|(from, _)| there.contains(from));
                there = next.map(|(_, end)| end).collect();
            }
            there.into_iter().any(|end| is_so(spot(end), *last))
        };
        spot(place).labels.contains(self.label)
            && self.own.is_none_or(|own| is_so(spot(place), own))
            && self.trail.as_ref().is_none_or(leads)
    }
}

fn of_x() -> impl Strategy<Value = OfX> {
    let comparison = prop_oneof![
        4 => Just(Comparison::Equal),
        1 => Just(Comparison::Unequal),
        1 => Just(Comparison::Less),
        1 => Just(Comparison::AtMost),
        1 => Just(Comparison::More),
        1 => Just(Comparison::AtLeast),
    ];
    (comparison, 0_i64..3)
}

fn conditionals() -> impl Strategy<Value = Conditional> {
    let label = || prop::sample::select(NODE_LABELS.to_vec());
    let edge = prop::sample::select(EDGE_LABELS.to_vec());
    let heading = prop::sample::select(vec![Heading::Onward, Heading::Backward, Heading::Either]);
    let trails = || {
        let leg = (edge.clone(), heading.clone(), label());
        (vec(leg, 1..=2), of_x())
    };
    let when = prop_oneof![
        of_x().prop_map(|own| (Some(own), None)),
        trails().prop_map(|trail| (None, Some(trail))),
        (of_x(), trails()).prop_map(|(own, trail)| (Some(own), Some(trail))),
    ];
    let right = prop_oneof![
        3 => Just(Right::See),
        1 => Just(Right::Read(Extent::All)),
        1 => Just(Right::Read(Extent::Property(name("x")))),
    ];
    (label(), right, when).prop_map(|(label, right, (own, trail))| Conditional {
        label,
        right,
        own,
        trail,
    })
}

/// What someone is permitted of a made-up graph.
#[derive(Debug, Clone)]
struct Allowance {
    always: Allowed,
    sometimes: Vec<Conditional>,
}

impl Allowance {
    fn allowed(&self) -> Allowed {
        let sometimes = self.sometimes.iter().map(Conditional::permit);
        self.always.iter().cloned().chain(sometimes).collect()
    }
}

/// Some of what there is to permit of a made-up graph. Everyone may read the
/// `id` of what they see, by which the answers are told apart.
fn allowances() -> impl Strategy<Value = Allowance> {
    let every_node = NODE_LABELS
        .map(nodes)
        .into_iter()
        .chain([Selected::AllNodes]);
    let every_edge = EDGE_LABELS
        .map(edges)
        .into_iter()
        .chain([Selected::AllEdges]);
    let all: Vec<_> = every_node
        .flat_map(|of| [see(of.clone()), read(of.clone(), "x"), read_all(of)])
        .chain(every_edge.map(see))
        .collect();
    let most = all.len();
    let some = prop::sample::subsequence(all, 0..=most);
    // Whoever sees all vertices anyway tells nothing of conditions.
    let few = prop::sample::subsequence(EDGE_LABELS.map(edges).map(see).to_vec(), 1..=2);
    let few = few.prop_map(|few| [few, vec![read(Selected::AllNodes, "x")]].concat());
    let some = prop_oneof![some, few];
    (some, vec(conditionals(), 0..=4)).prop_map(|(some, sometimes)| Allowance {
        always: some
            .into_iter()
            .chain([read(Selected::AllNodes, "id")])
            .collect(),
        sometimes,
    })
}

/// What is left of `drawing` for whoever has `allowance`, and the place that
/// each node had in it.
fn left(drawing: &Drawing, allowance: &Allowance) -> (Drawing, Vec<usize>) {
    let has = |permit: Permit| allowance.always.iter().any(|held| *held == permit);
    let sees = |label: &str| has(see(Selected::AllNodes)) || has(see(nodes(label)));
    let reads = |of: Selected| has(read(of.clone(), "x")) || has(read_all(of));
    let mut places = Vec::new();
    let mut spots = Vec::new();
    for (place, spot) in drawing.spots.iter().enumerate() {
        let may = |label: &str, is_to_see: bool| {
            let mut all = allowance.sometimes.iter();
            all.any(|when| {
                let is_right = (when.right == Right::See) == is_to_see;
                is_right && when.label == label && when.is_of(drawing, place)
            })
        };
        let labels = spot.labels.iter().copied();
        let labels: BTreeSet<_> = labels
            .filter(|label| sees(label) || may(label, true))
            .collect();
        if labels.is_empty() && !has(see(Selected::AllNodes)) {
            continue;
        }
        let mut each = labels.iter();
        let is_read =
            reads(Selected::AllNodes) || each.any(|label| reads(nodes(label)) || may(label, false));
        let x = spot.x.filter(|_| is_read);
        places.push(place);
        spots.push(Spot { labels, x });
    }
    let place = |old: usize| places.iter().position(|place| *place == old);
    let lines = drawing.lines.iter().filter_map(|(from, label, to)| {
        let is_seen = has(see(Selected::AllEdges)) || has(see(edges(label)));
        is_seen.then_some((place(*from)?, *label, place(*to)?))
    });
    let lines = lines.collect();
    (Drawing { spots, lines }, places)
}

/// Asks `all` of `drawing` for whoever has `allowance`, and of what is left of
/// it for them.
fn check(drawing: &Drawing, allowance: &Allowance, all: &[Asked]) -> Result<(), TestCaseError> {
    let allowed = &allowance.allowed();
    let (left, places) = left(drawing, allowance);
    let places = places
        .into_iter()
        .map(|place| i64::try_from(place).unwrap());
    let hidden = held(drawing);
    let indexed = NODE_LABELS.into_iter().fold(held(drawing), |held, label| {
        held.indexed([label, "x"], Sharing::Many)
    });
    let indexed = indexed.ready();
    let gone = held_as(&left, places);
    let few = |asked: &&Asked| asked.most_matches(drawing) <= MOST_MATCHES;
    for asked in all.iter().filter(few) {
        let text = asked.to_string();
        let wanted = gone.gql(&text, &BTreeMap::new());
        let wanted = wanted.map_err(|error| TestCaseError::fail(format!("{text}: {error}")))?;
        for held in [&hidden, &indexed] {
            for tell in [Held::seen, Held::seen_apart] {
                let told = tell(held, allowed, &Text::gql(&text), &BTreeMap::new());
                let told = told.map_err(|error| TestCaseError::fail(format!("{text}: {error}")))?;
                prop_assert_eq!(told.columns(), wanted.columns());
                prop_assert_eq!(table(asked, &told), table(asked, &wanted), "{}", &text);
            }
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 96,
        max_shrink_time: 10_000,
        ..ProptestConfig::default()
    })]

    //= docs/queries.md#permissions
    //# What someone may not see is answered as if it did not exist
    #[test]
    fn what_is_hidden_is_as_if_it_were_gone(
        drawing in drawings(),
        allowed in allowances(),
        asked in vec(queries(), 16),
    ) {
        check(&drawing, &allowed, &asked)?;
    }
}

/// Ada, a member of staff, manages Bob and knows Cyd, a spy, who pays Bob.
fn office() -> Held {
    let mut held = Held::new(&[], &[], &[]);
    let edits = [
        "INSERT (:Person&Staff {name: 'Ada', salary: 9})",
        "INSERT (:Person {name: 'Bob', salary: 5})",
        "INSERT (:Person&Spy {name: 'Cyd', salary: 7})",
        "INSERT (:Spy {name: 'Dot', salary: 8})",
        "MATCH (a {name: 'Ada'}), (b {name: 'Bob'}) \
         INSERT (a)-[:Manages {since: 2020, secret: 'x'}]->(b), (a)-[:Knows]->(b)",
        "MATCH (a {name: 'Ada'}), (d {name: 'Dot'}) \
         INSERT (a)-[:Knows {since: 1}]->(d), (a)-[:Knows]->(d), (d)-[:Pays {sum: 3}]->(a)",
    ];
    for edit in edits {
        let _done = held.edit(edit, &BTreeMap::new()).unwrap();
    }
    held
}

fn text(text: &str) -> Value {
    Value::Text(text.into())
}

fn people() -> Vec<Permit> {
    vec![see(nodes("Person")), read(nodes("Person"), "name")]
}

//= docs/queries.md#permissions
//# A node is seen by anyone who may see one of its labels, and shows only
//# those labels.
#[test]
fn a_vertex_shows_only_the_labels_that_are_seen() {
    let held = office();
    let answer = gql(&held, &people(), "MATCH (n) RETURN n ORDER BY n.name");
    let part = |row: &[Value], name: &str| {
        let Value::Record(parts) = &row[0] else {
            panic!("{row:?} is no vertex");
        };
        parts
            .iter()
            .find(|(part, _)| part == name)
            .unwrap()
            .1
            .clone()
    };
    let person = Value::List(vec![text("Person")]);
    // Dot is a spy and nothing else.
    let expected = ["Ada", "Bob", "Cyd"].map(|name| {
        let properties = Value::Record(vec![("name".into(), text(name))]);
        (person.clone(), properties)
    });
    let shown: Vec<_> = answer
        .iter()
        .map(|row| (part(row, "labels"), part(row, "properties")))
        .collect();
    assert_eq!(shown, expected);
    let spies = gql(&held, &people(), "MATCH (n:Spy) RETURN n.name");
    assert_eq!(spies, Vec::<Vec<_>>::new());
}

#[test]
fn a_property_that_may_not_be_read_is_not_there() {
    let held = office();
    let salary = "MATCH (n:Person) WHERE n.salary IS NOT NULL RETURN COUNT(*)";
    assert_eq!(gql(&held, &people(), salary), [[Value::Int64(0)]]);
    let staff = [
        people(),
        vec![see(nodes("Staff")), read_all(nodes("Staff"))],
    ]
    .concat();
    let salaries = "MATCH (n:Person) RETURN n.name AS name, n.salary ORDER BY name";
    let nine = Value::Int64(9);
    let rows = [("Ada", nine), ("Bob", Value::Null), ("Cyd", Value::Null)];
    assert_eq!(
        gql(&held, &staff, salaries),
        rows.map(|(name, paid)| vec![text(name), paid])
    );
}

#[test]
fn reading_is_of_no_use_where_nothing_is_seen() {
    let held = office();
    let allowed = [
        read_all(nodes("Person")),
        read_all(Selected::AllNodes),
        see(Selected::AllEdges),
    ];
    assert_eq!(
        gql(&held, &allowed, "MATCH (n) RETURN COUNT(*)"),
        [[Value::Int64(0)]]
    );
    assert_eq!(
        gql(&held, &allowed, "MATCH ()-[r]->() RETURN COUNT(*)"),
        [[Value::Int64(0)]]
    );
}

/// Someone who sees some of the graph has its shards take the rows as far as
/// one who sees all: only a vertex at the end of the way is looked at on its
/// own, where it is on another shard.
#[test]
fn a_row_goes_as_far_on_a_shard_as_for_one_who_sees_all() {
    let names = [Named::NodeLabel(name("N")), Named::EdgeLabel(name("R"))];
    let node = Node {
        labels: vec!["N"],
        properties: BTreeMap::new(),
    };
    let one = [[Value::Int64(1)]];
    for (step, trips) in [(2, [1, 1]), (1, [3, 4])] {
        let links = [0, 1, 2].map(|at| Link {
            from: at * step,
            label: "R",
            to: (at + 1) * step,
        });
        let held = Held::new(&names, &vec![node.clone(); 7], &links);
        let first = held.nodes()[0].to_bits();
        let text = format!(
            "MATCH (a)-[:R]->(b)-[:R]->(c)-[:R]->(d) \
             WHERE ELEMENT_ID(a) = {first} RETURN count(*) AS n"
        );
        let open = held.spread(&text, &BTreeMap::new()).unwrap();
        let before = held.trips();
        let allowed = [see(nodes("N")), see(edges("R"))].into_iter().collect();
        let seen = held.seen_apart(&allowed, &Text::gql(&text), &BTreeMap::new());
        assert_eq!(open.rows(), one);
        assert_eq!(seen.unwrap().rows(), one);
        assert_eq!([before, held.trips() - before], trips, "{step} apart");
        assert_eq!(held.fetched(), 0, "{step} apart");
    }
}

//= docs/queries.md#permissions
//# An edge is seen when its label and both of its ends are.
#[test]
fn an_edge_is_seen_with_both_of_its_ends() {
    let held = office();
    let knows = [people(), vec![see(edges("Knows"))]].concat();
    for hop in [
        "(a)-[r:Knows]->(b)",
        "(b)<-[r:Knows]-(a)",
        "(a)-[r]->(b)",
        "(a)-[r]->{1,3}(b)",
    ] {
        let count = format!("MATCH {hop} RETURN COUNT(*)");
        assert_eq!(gql(&held, &knows, &count), [[Value::Int64(1)]], "{hop}");
    }
    // Nothing but the edge leads to the other end, whose label tells.
    let staff = [knows.clone(), vec![see(nodes("Staff"))]].concat();
    let whom = "MATCH (:Staff)-[:Knows]->(b) RETURN b.name";
    let bob = [[text("Bob")]];
    assert_eq!(gql(&held, &staff, whom), bob);
    let all = [knows, vec![see(Selected::AllNodes)]].concat();
    let count = "MATCH (a)-[r]->(b) RETURN COUNT(*)";
    assert_eq!(gql(&held, &all, count), [[Value::Int64(3)]]);
}

#[test]
fn edges_are_counted_alone_only_where_each_end_is_seen() {
    let held = office();
    let count = "MATCH ()-[:Knows]->() RETURN COUNT(*)";
    let looked = |allowed: &[Permit]| {
        let allowed = allowed.iter().cloned().collect();
        let before = held.ends();
        let answer = held.seen(&allowed, &Text::gql(count), &BTreeMap::new());
        (answer.unwrap().rows().to_vec(), held.ends() - before)
    };
    let all = [see(Selected::AllNodes), see(edges("Knows"))];
    assert_eq!(looked(&all), (vec![vec![Value::Int64(3)]], 0));
    let (rows, ends) = looked(&[people(), vec![see(edges("Knows"))]].concat());
    assert_eq!(rows, [[Value::Int64(1)]], "one leads to who is hidden");
    assert!(ends > 0, "which tells that it does");
}

#[test]
fn what_an_edge_has_is_read_by_its_own_label() {
    let held = office();
    let some = [
        people(),
        vec![
            see(edges("Manages")),
            read(edges("Manages"), "since"),
            see(edges("Knows")),
        ],
    ]
    .concat();
    let since = "MATCH (a)-[r:Manages]->(b) RETURN r.since, r.secret";
    let of_ada = [[Value::Int64(2020), Value::Null]];
    assert_eq!(gql(&held, &some, since), of_ada);
    let back = "MATCH (b)<-[r:Manages]-(a) RETURN r.since, r.secret";
    assert_eq!(gql(&held, &some, back), of_ada);
    let any = "MATCH (a:Person)-[r]->(b:Person) WHERE r.since IS NOT NULL RETURN r.since, r.secret";
    assert_eq!(gql(&held, &some, any), of_ada);
    let all = [some, vec![read_all(Selected::AllEdges)]].concat();
    let secret = "MATCH (a)-[r:Manages]->(b) RETURN r.secret";
    assert_eq!(gql(&held, &all, secret), [[text("x")]]);
}

#[test]
fn an_index_of_edges_is_left_alone() {
    let held = office().indexed(["Knows", "since"], Sharing::Many).ready();
    let knows = [
        people(),
        vec![see(edges("Knows")), read_all(edges("Knows"))],
    ]
    .concat();
    let since = "MATCH (a)-[r:Knows]->(b) WHERE r.since = 1 RETURN COUNT(*)";
    assert_eq!(gql(&held, &knows, since), [[Value::Int64(0)]]);
    let spies = [knows, vec![see(nodes("Spy"))]].concat();
    assert_eq!(gql(&held, &spies, since), [[Value::Int64(1)]]);
    assert_eq!(held.looks(), 0);
}

#[test]
fn an_index_of_what_is_seen_is_read() {
    let held = office().indexed(["Person", "name"], Sharing::Many).ready();
    let ada = "MATCH (n:Person {name: 'Ada'}) RETURN n.name";
    assert_eq!(gql(&held, &people(), ada), [[text("Ada")]]);
    assert_eq!(held.looks(), 2, "one for each way to ask");
    let blind = [see(nodes("Person"))];
    assert_eq!(gql(&held, &blind, ada), Vec::<Vec<_>>::new());
    assert_eq!(held.looks(), 2, "it would tell who has the name");
}

#[test]
fn sql_knows_no_table_of_what_is_hidden() {
    let held = office();
    let count = "SELECT COUNT(*) FROM \"Person\"";
    assert_eq!(sql(&held, &people(), count).unwrap(), [[Value::Int64(3)]]);
    let hidden = sql(&held, &people(), "SELECT COUNT(*) FROM \"Spy\"");
    let unheard = sql(&held, &people(), "SELECT COUNT(*) FROM \"Sky\"");
    let said = |told: Result<Vec<Vec<Value>>, Failed>| match told {
        Ok(rows) => format!("{rows:?}"),
        Err(unfit) => unfit.to_string(),
    };
    assert_eq!(said(hidden).replace("Spy", "Sky"), said(unheard));
}

#[test]
fn a_hidden_name_is_as_one_that_nobody_wrote() {
    let held = office();
    let allowed: Allowed = people().into_iter().collect();
    let view = View::new(&allowed, held.catalog());
    let labels = view.catalog().node_labels().map(|(_, name)| name.clone());
    assert_eq!(labels.collect::<Vec<Name>>(), [name("Person")]);
    assert_eq!(view.catalog().edge_labels().count(), 0);
    let has = |property| view.catalog().property(&name(property)).is_some();
    assert_eq!(["name", "salary", "since"].map(has), [true, false, false]);
}

/// Two who met twice, which keeps what is `INLINE` with the edge, and once
/// more alike, which has it apart.
fn met() -> crate::graph::asked::Asked {
    let mut asked = crate::graph::asked::Asked::default();
    asked.does("CREATE TABLE person (no INTEGER PRIMARY KEY)");
    asked.does(
        "CREATE EDGE TABLE met (FROM person TO person, \
         year INTEGER STORAGE INLINE, price INTEGER STORAGE INLINE)",
    );
    asked.writes("INSERT (:person {no: 1}), (:person {no: 2})");
    let edge = |price: u8| format!("(a)-[:met {{year: 2020, price: {price}}}]->(b)");
    let edges = [7, 7, 8].map(edge).join(", ");
    let ends = "MATCH (a:person {no: 1}), (b:person {no: 2})";
    asked.writes(&format!("{ends} INSERT {edges}"));
    asked
}

/// Whether `value` has something under `name` in it.
fn says(value: &Value, name: &str) -> bool {
    let bytes = value.to_binary_bytes().unwrap();
    bytes
        .windows(name.len())
        .any(|part| part == name.as_bytes())
}

#[test]
fn a_column_beside_its_edge_is_read_where_it_may_be() {
    let asked = met();
    let some = |property| {
        vec![
            see(nodes("person")),
            see(edges("met")),
            read(edges("met"), property),
        ]
    };
    let both = "MATCH ()-[m:met]->() RETURN m.year, m.price ORDER BY m.year, m.price";
    let int = Value::Int32;
    let years = vec![vec![int(2020), Value::Null]; 3];
    assert_eq!(gql(asked.held(), &some("year"), both), years);
    let prices = [7, 7, 8].map(|price| vec![Value::Null, int(price)]);
    assert_eq!(gql(asked.held(), &some("price"), both), prices);
    let by_price = "MATCH ()-[m:met]->() WHERE m.price = 7 RETURN COUNT(*)";
    let count = |allowed: &[Permit]| gql(asked.held(), allowed, by_price);
    assert_eq!(count(&some("year")), [[Value::Int64(0)]]);
    assert_eq!(count(&some("price")), [[Value::Int64(2)]]);
    // The whole edge says no more than its parts.
    let whole = "MATCH ()-[m:met]->() RETURN m";
    let told = gql(asked.held(), &some("year"), whole);
    assert_eq!(told.len(), 3);
    assert!(told.iter().flatten().all(|edge| says(edge, "year")));
    assert!(!told.iter().flatten().any(|edge| says(edge, "price")));
    let hidden = [see(nodes("person")), see(Selected::AllNodes)];
    assert_eq!(gql(asked.held(), &hidden, whole), Vec::<Vec<_>>::new());
}

#[test]
fn a_column_beside_its_vertex_is_read_where_it_may_be() {
    let mut asked = crate::graph::asked::Asked::default();
    asked.does(
        "CREATE TABLE person (no INTEGER PRIMARY KEY, \
         year INTEGER STORAGE INLINE, price INTEGER STORAGE INLINE)",
    );
    asked.writes("INSERT (:person {no: 1, year: 2020, price: 7}), (:person {no: 2, price: 8})");
    let int = Value::Int32;
    let some = |property| vec![see(nodes("person")), read(nodes("person"), property)];
    let both = "MATCH (p:person) RETURN p.year, p.price ORDER BY p.year, p.price";
    let years = [vec![int(2020), Value::Null], vec![Value::Null; 2]];
    let found = gql(asked.held(), &some("year"), both);
    assert!(
        found.len() == 2 && years.iter().all(|row| found.contains(row)),
        "{found:?}"
    );
    let prices = [7, 8].map(|price| vec![Value::Null, int(price)]);
    assert_eq!(gql(asked.held(), &some("price"), both), prices);
    let by_price = "MATCH (p:person) WHERE p.price = 7 RETURN COUNT(*)";
    let count = |allowed: &[Permit]| gql(asked.held(), allowed, by_price);
    assert_eq!(count(&some("year")), [[Value::Int64(0)]]);
    assert_eq!(count(&some("price")), [[Value::Int64(1)]]);
    let whole = "MATCH (p:person) RETURN p";
    let told = gql(asked.held(), &some("year"), whole);
    assert!(told.iter().flatten().any(|person| says(person, "year")));
    assert!(!told.iter().flatten().any(|person| says(person, "price")));
}

#[test]
fn a_column_that_may_be_read_of_others_is_hidden_where_its_vertex_lies() {
    let mut asked = crate::graph::asked::Asked::default();
    asked.does("CREATE TABLE person (no INTEGER PRIMARY KEY, price INTEGER STORAGE INLINE)");
    asked.writes("INSERT (:person {no: 1, price: 7}), (:person&sold {no: 2, price: 8})");
    let some = [
        see(nodes("person")),
        see(nodes("sold")),
        read(nodes("sold"), "price"),
    ];
    let prices = "MATCH (p:person) RETURN p.price ORDER BY p.price";
    let found = gql(asked.held(), &some, prices);
    assert_eq!(found.len(), 2);
    assert!(found.contains(&vec![Value::Int32(8)]) && found.contains(&vec![Value::Null]));
    let one = "MATCH (p:person) WHERE p.price = 7 RETURN COUNT(*)";
    assert_eq!(gql(asked.held(), &some, one), [[Value::Int64(0)]]);
    let whole = gql(asked.held(), &some, "MATCH (p:person) RETURN p");
    let told = whole.iter().flatten();
    assert_eq!(told.filter(|person| says(person, "price")).count(), 1);
}

#[test]
fn what_someone_sees_of_a_catalog_is_not_kept_for_all_of_it() {
    let asked = met();
    let catalog = asked.held().catalog();
    let year = |property| [see(edges("met")), read(edges("met"), property)];
    let some = View::new(&year("year").into_iter().collect(), catalog);
    let _hidden = some.catalog().encode().unwrap_err();
    let _all = catalog.encode().unwrap();
}
