//! What a catalog says of a graph as it changes.

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_codec::DecodeError;
use oleaph_data::{PropertyId, Reading};
use proptest::collection::vec;
use proptest::prelude::*;

use super::index::by::By;
use super::index::{Finds, Phase, Sharing, Unindexed};
use super::permit::{Allowed, Extent, Permit, Right, Selected};
use super::table::Rows;
use super::table::alteration::tests::{begun, done, indexed};
use super::{Catalog, Name, Named, Undeclared, Unnamed};

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

fn named() -> impl Strategy<Value = Named> {
    ("[abAB]{1,2}", 0..3).prop_map(|(text, kind)| match kind {
        0 => Named::NodeLabel(name(&text)),
        1 => Named::EdgeLabel(name(&text)),
        _ => Named::Property(name(&text)),
    })
}

/// The number `catalog` has for `named`.
fn number(catalog: &Catalog, named: &Named) -> Option<u16> {
    match named {
        Named::NodeLabel(name) => catalog.node_label(name).map(NodeLabel::id),
        Named::EdgeLabel(name) => catalog.edge_label(name).map(EdgeLabel::id),
        Named::Property(name) => catalog.property(name).map(PropertyId::get),
    }
}

proptest! {
        #[test]
        fn a_name_keeps_its_number_through_every_change(
            steps in vec((named(), proptest::option::of(0_u16..4)), 0..24),
        ) {
            let mut catalog = Catalog::default();
            let mut known = Vec::<(Named, u16)>::new();
            for (named, chosen) in steps {
                let changed = chosen.map_or_else(
|| catalog.learn([&named]),
|chosen| catalog.call(chosen, &named),
);
                let before = number(&catalog, &named);
                match changed {
                    Ok(next) => {
                        let given = number(&next, &named).unwrap();
                        prop_assert_eq!(next.version() > catalog.version(), before.is_none());
                        prop_assert!(before.is_none_or(|before| before == given));
                        prop_assert_eq!(chosen.unwrap_or(given), given);
                        known.push((named, given));
                        catalog = next;
                    }
                    Err(Unnamed::Taken { .. }) => {
prop_assert!(before.is_none() || before != chosen, "it was so");
}
                    Err(other) => prop_assert!(false, "{}", other),
                }
                for (earlier, given) in &known {
                    prop_assert_eq!(number(&catalog, earlier), Some(*given));
                }
                let bytes = catalog.encode().unwrap();
                prop_assert_eq!(Catalog::decode(&bytes), Ok(catalog.clone()));
            }
        }
    }

#[test]
fn a_catalog_has_indexes_of_the_labels_it_gave() {
    let catalog = Catalog::default()
        .call(7, &Named::NodeLabel(name("Mine")))
        .unwrap()
        .learn([&Named::NodeLabel(name("Person"))])
        .unwrap();
    let age = PropertyId::new(1);
    let mine = (catalog.node_label(&name("Mine")).unwrap(), age);
    assert_eq!(
        catalog.index(&name("i"), mine, Sharing::Many),
        Err(Unindexed::Foreign(7))
    );
    let person = (catalog.node_label(&name("Person")).unwrap(), age);
    let (mut catalog, id) = catalog.index(&name("i"), person, Sharing::Many).unwrap();
    for phase in [Phase::Ready, Phase::Leaving, Phase::Gone] {
        let next = catalog.advance(id, phase).unwrap();
        assert!(next.version() > catalog.version(), "a newer one");
        assert_eq!(next.indexes().get(id).unwrap().phase(), phase);
        assert_eq!(Catalog::decode(&next.encode().unwrap()), Ok(next.clone()));
        assert_eq!(next.advance(id, phase), Ok(next.clone()), "it is there");
        catalog = next;
    }
    assert_eq!(catalog.advance(id, Phase::Leaving), Ok(catalog.clone()));
    let untimely = Unindexed::Untimely(name("i"));
    assert_eq!(catalog.advance(id, Phase::Ready), Err(untimely));
    let last = catalog.forget(id).unwrap();
    assert!(last.version() > catalog.version(), "a newer one");
    assert_eq!(last.indexes().get(id), None);
    assert_eq!(last.forget(id), Err(Unindexed::Missing(id)));
}

#[test]
fn a_stretch_of_an_index_that_is_not_seen_is_none() {
    let names = [
        Named::NodeLabel(name("Person")),
        Named::Property(name("Age")),
    ];
    let catalog = Catalog::default().learn(&names).unwrap();
    let person = catalog.node_label(&name("Person")).unwrap();
    let age = (person, catalog.property(&name("Age")).unwrap());
    let (catalog, id) = catalog.index(&name("i"), age, Sharing::Many).unwrap();
    let (_, stretch) = catalog.stretches(id, &[]).pop().unwrap();
    assert!(catalog.indexes().of(&stretch).is_some());
    let nodes = |right| Permit::new(Selected::Nodes(name("Person")), right);
    let see = nodes(Right::See);
    let read = nodes(Right::Read(Extent::All));
    for (permits, is_there) in [(vec![see.clone(), read], true), (vec![see], false)] {
        let allowed: Allowed = permits.into_iter().collect();
        let seen = catalog.seen(&catalog.visible(&allowed), None);
        assert_eq!(
            seen.indexes().of(&stretch).is_some(),
            is_there,
            "{allowed:?}"
        );
    }
}

#[test]
fn an_index_shows_only_what_may_be_read() {
    shows_only_what_may_be_read(Finds::Read(Reading::Words));
    shows_only_what_may_be_read(Sharing::Many.into());
}

fn shows_only_what_may_be_read(finds: Finds) {
    let names = ["says", "owner", "rank"].map(|property| Named::Property(name(property)));
    let catalog = Catalog::default().learn(&names).unwrap();
    let catalog = catalog.learn([&Named::NodeLabel(name("note"))]).unwrap();
    let note = catalog.node_label(&name("note")).unwrap();
    let [says, owner, rank] =
        ["says", "owner", "rank"].map(|property| catalog.property(&name(property)).unwrap());
    let by: By = By::from(says).keeping([owner, rank]).unwrap();
    let indexed = |held: &Catalog, called: &str| {
        let index = held.index(&name(called), (note, by.clone()), finds);
        index.unwrap()
    };
    let (made, id) = indexed(&catalog, "i");
    let (made, same) = indexed(&made, "j");
    assert_eq!(id, same, "it is there by both names");
    let nodes = |right| Permit::new(Selected::Nodes(name("note")), right);
    let read = |property| nodes(Right::Read(Extent::Property(name(property))));
    let see = || nodes(Right::See);
    for (permits, beside) in [
        (
            vec![see(), nodes(Right::Read(Extent::All))],
            Some(vec![owner, rank]),
        ),
        (vec![see(), read("says"), read("rank")], Some(vec![rank])),
        (vec![see(), read("rank")], None),
        (vec![read("says")], None),
    ] {
        let allowed: Allowed = permits.into_iter().collect();
        let seen = made.seen(&made.visible(&allowed), None);
        let index = seen.indexes().get(id);
        let shown = index.map(|index| index.by().beside().to_vec());
        assert_eq!(shown, beside, "{allowed:?}");
        let each = seen.each_index().map(|(_, one)| {
            let called = one.name().to_string();
            (called, one.by().beside().to_vec())
        });
        let wanted = beside.into_iter().flat_map(|beside| {
            let both = ["i", "j"].map(str::to_owned);
            both.map(|called| (called, beside.clone()))
        });
        assert!(each.eq(wanted), "{allowed:?}");
    }
}

/// A catalog with the tables `a` and `b`, and what they are.
fn two_tables() -> (Catalog, [Rows; 2]) {
    let (one, a) = done(&Catalog::default(), "CREATE TABLE a (x INTEGER, y INTEGER)");
    let (both, b) = done(&one, "CREATE TABLE b (x INTEGER PRIMARY KEY)");
    (both, [a, b])
}

#[test]
fn a_key_comes_after_its_index_and_goes_with_it() {
    let (both, [a, _]) = two_tables();
    let key = "ALTER TABLE a ADD CONSTRAINT k UNIQUE (x)";
    let (bare, _) = indexed(&both, "other", a, "y");
    assert_eq!(begun(&bare, key).0, Err(Undeclared::Unkept(name("a"))));
    let (with, its) = indexed(&bare, "k", a, "x");
    assert_eq!(with.sharing(its), Some(Sharing::One));
    let bound = begun(&with, key).0.unwrap();
    assert_eq!(bound.table(a).unwrap().keys().len(), 1);
    assert_eq!(bound.leaving(a), []);
    let without = begun(&bound, "ALTER TABLE a DROP CONSTRAINT k").0.unwrap();
    assert_eq!(without.leaving(a), [its]);
}

#[test]
fn what_is_left_of_a_table_is_what_had_its_label_and_what_is_in_its_indexes() {
    let (both, [_, b]) = two_tables();
    let (with, its) = indexed(&both, "b_pkey", b, "x");
    assert!(!with.has_left());
    let leaving = with.leave(b).unwrap();
    let since = leaving.table(b).unwrap().since();
    let gone = leaving.undeclare(b, since).unwrap();
    assert_eq!(gone.leaving(b), [its]);
    let discarded: Vec<_> = gone.discarded().collect();
    let indexed = gone.cleared(&discarded);
    assert!(indexed.discarded().next().is_none() && indexed.has_left());
    let labelled = gone.advance(its, Phase::Gone).unwrap().forget(its).unwrap();
    assert!(labelled.ending().is_empty() && labelled.has_left());
    assert!(!labelled.cleared(&discarded).has_left());
}

#[test]
fn what_edges_of_a_label_carry_goes_once_there_are_none() {
    let (one, _) = two_tables();
    let (both, edges) = done(
        &one,
        "CREATE EDGE TABLE e (FROM a TO b, n INT STORAGE INLINE)",
    );
    let Rows::Edges(label) = edges else {
        panic!("{edges:?}")
    };
    let leaving = both.leave(edges).unwrap();
    let since = leaving.table(edges).unwrap().since();
    let gone = leaving.undeclare(edges, since).unwrap();
    assert!(gone.layouts().get(label).is_some(), "some may be there");
    let discarded: Vec<_> = gone.discarded().collect();
    assert!(gone.cleared(&discarded).layouts().get(label).is_none());
}

#[test]
fn a_catalog_concerns_whoever_knows_what_it_changed() {
    let (older, [a, b]) = two_tables();
    let after = |sql| {
        let (newer, rows) = done(&older, sql);
        (newer.concerns(&older), older.has(rows))
    };
    assert!(!older.concerns(&older));
    let wider = "ALTER TABLE a ADD COLUMN z INTEGER";
    assert_eq!(after(wider), (true, true));
    assert_eq!(after("CREATE TABLE c (x INTEGER)"), (false, false));
    let referring = "CREATE TABLE c (x INTEGER REFERENCES b)";
    assert_eq!(after(referring), (true, false), "it has a say in `b`");
    let between = "CREATE EDGE TABLE c (FROM a TO b)";
    assert_eq!(after(between), (true, false), "it goes from `a`");
    for rows in [a, b] {
        assert!(indexed(&older, "i", rows, "x").0.concerns(&older));
    }
    let (more, c) = done(&older, "CREATE TABLE c (x INTEGER)");
    assert!(!indexed(&more, "i", c, "x").0.concerns(&older));
}

#[test]
fn an_index_left_half_built_is_the_one_to_go_on_with() {
    let person = Named::NodeLabel(name("Person"));
    let catalog = Catalog::default().learn([&person]).unwrap();
    let label = catalog.node_label(&name("Person")).unwrap();
    let [age, size] = [1, 2].map(|number| (label, PropertyId::new(number)));
    let i = name("i");
    let (begun, id) = catalog.index(&i, age, Sharing::Many).unwrap();
    assert!(matches!(begun.building(id), Ok(Some(_))));
    assert_eq!(begun.index(&i, age, Sharing::Many), Ok((begun.clone(), id)));
    let named = Err(Unindexed::Named(i.clone()));
    assert_eq!(begun.index(&i, size, Sharing::Many), named);
    assert_eq!(begun.index(&i, age, Sharing::One), named);
    assert_eq!(begun.index_called(&i, Some(Sharing::Many.into())), Some(id));
    assert_eq!(begun.index_called(&i, None), Some(id));
    assert_eq!(begun.index_called(&i, Some(Sharing::One.into())), None);
    assert_eq!(begun.index_called(&name("j"), None), None);

    let ready = begun.advance(id, Phase::Ready).unwrap();
    assert!(matches!(ready.building(id), Ok(None)));
    assert_eq!(ready.index(&i, age, Sharing::Many), named);
    let leaving = ready.advance(id, Phase::Leaving).unwrap();
    let untimely = leaving.building(id).unwrap_err();
    assert_eq!(untimely, Unindexed::Untimely(i.clone()));
    assert_eq!(leaving.index(&i, age, Sharing::Many), named);
    for held in [&ready, &leaving] {
        let unnamed = held.unname(id).unwrap();
        assert_eq!(unnamed.indexes().get(id).unwrap().phase(), Phase::Leaving);
        assert_eq!(unnamed.index_called(&i, None), None);
        let (again, other) = unnamed.index(&i, age, Sharing::Many).unwrap();
        assert_eq!(again.index_called(&i, None), Some(other));
        assert_ne!(other, id);
    }
    let missing = catalog.building(id).unwrap_err();
    assert_eq!(missing, Unindexed::Missing(id));
    assert_eq!(
        catalog.advance(id, Phase::Ready),
        Err(Unindexed::Missing(id))
    );
}

#[test]
fn other_bytes_are_no_catalog() {
    let labels = |entries: &[(u16, &str)]| {
        let mut bytes = 1_u64.to_le_bytes().to_vec();
        // The last number that was given.
        bytes.extend_from_slice(&0xFFFE_u16.to_le_bytes());
        bytes.extend_from_slice(&u32::try_from(entries.len()).unwrap().to_le_bytes());
        for (number, name) in entries {
            bytes.extend_from_slice(&number.to_le_bytes());
            oleaph_codec::put_bytes(&mut bytes, name.as_bytes()).unwrap();
        }
        // None discarded or to spare, no edge labels, no properties, no index was ever made, no
        // tables, no sequences, no layouts, no columns, no comments, no
        // views, no functions, no enumerated types, no domains.
        bytes.extend_from_slice(&[0; 92]);
        Catalog::decode(&bytes).map(|catalog| catalog.node_labels().count())
    };
    assert_eq!(labels(&[(1, "a"), (2, "b"), (0xFFFE, "c")]), Ok(3));
    for (entries, why) in [
        ([(2, "a"), (1, "b")], "out of order"),
        ([(1, "a"), (1, "b")], "a number twice"),
        ([(1, "a"), (2, "A")], "a label twice but for case"),
        ([(1, "a"), (2, "")], "no name"),
        ([(1, "a"), (0xFFFF, "b")], "the graph's own number"),
    ] {
        assert_eq!(labels(&entries), Err(DecodeError::Invalid), "{why}");
    }
    assert_eq!(Catalog::decode(&[0; 107]), Err(DecodeError::Trailing));
    assert_eq!(Catalog::decode(&[0; 105]), Err(DecodeError::Truncated));
}

#[test]
fn a_schema_is_told_from_others_and_goes_once_nothing_is_in_it() {
    let [shop, back] = ["Shop", "back"].map(name);
    let housed = Catalog::default().house(&shop).unwrap();
    assert_eq!(
        housed.house(&name("shop")),
        Err(Undeclared::SchemaExists(name("shop")))
    );
    assert_eq!(housed.unhouse(&back), Err(Undeclared::NoSchema(back)));
    let bytes = housed.encode().unwrap();
    assert_eq!(Catalog::decode(&bytes), Ok(housed.clone()));

    let (stocked, rows) = done(&housed, "CREATE TABLE shop.item (id INT PRIMARY KEY)");
    let within = stocked.within(&shop).map(|(_, name)| name.to_string());
    assert_eq!(within.collect::<Vec<_>>(), ["Shop.item"]);
    let first = stocked.called(rows);
    assert_eq!(
        stocked.unhouse(&shop),
        Err(Undeclared::Housing(shop.clone(), first))
    );
    let empty = housed.unhouse(&name("SHOP")).unwrap();
    assert_eq!(empty.schemas().count(), 0);
    assert!(empty.version() > housed.version());
}

#[test]
fn no_schema_is_made_around_what_is_there() {
    let sql = "CREATE TABLE \"shop.item\" (id INT PRIMARY KEY)";
    let (catalog, rows) = done(&Catalog::default(), sql);
    let [shop, back] = ["shop", "back"].map(name);
    let found = Undeclared::Unhoused(shop.clone(), catalog.called(rows));
    assert_eq!(catalog.house(&shop), Err(found.clone()));
    let housed = catalog.house(&back).unwrap();
    assert_eq!(housed.rehoused(&back, &shop), Err(found));
    assert_eq!(
        housed.rehoused(&shop, &back),
        Err(Undeclared::NoSchema(shop))
    );
    assert_eq!(
        housed.rehoused(&back, &back),
        Err(Undeclared::SchemaExists(back.clone()))
    );
    let store = name("store");
    let renamed = housed.rehoused(&back, &store).unwrap();
    let told = renamed.schemas().collect::<Vec<_>>();
    let since = housed.schemas().map(|(_, since)| since).next();
    assert_eq!(told, [(&store, since.unwrap())]);
}

#[test]
fn a_schema_is_told_to_whoever_may_see_something_in_it() {
    let mut catalog = Catalog::default();
    for schema in ["seen", "typed", "hidden"] {
        catalog = catalog.house(&name(schema)).unwrap();
    }
    let labels = ["ok".to_owned()];
    let catalog = catalog.enumerate(&name("typed.mood"), &labels).unwrap();
    let (catalog, _) = done(&catalog, "CREATE TABLE seen.item (id INT PRIMARY KEY)");
    let (catalog, _) = done(&catalog, "CREATE TABLE hidden.item (no INT PRIMARY KEY)");
    let item = || Selected::Nodes(name("seen.item"));
    let rights = [Right::See, Right::Read(Extent::All)];
    let allowed: Allowed = rights
        .map(|right| Permit::new(item(), right))
        .into_iter()
        .collect();
    let seen = catalog.seen(&catalog.visible(&allowed), None);
    let told: Vec<_> = seen.schemas().map(|(schema, _)| schema.as_str()).collect();
    assert_eq!(told, ["seen", "typed"]);
}
