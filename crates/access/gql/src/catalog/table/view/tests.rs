//! Views by themselves: which read what, and how they are kept.

use proptest::prelude::*;

use super::{Instead, Regard, Virtual, Virtuals};
use crate::catalog::name::Name;
use crate::catalog::table::Undeclared;
use oleaph_codec::Reader;

fn name(name: &str) -> Name {
    Name::new(name).unwrap()
}

/// A view of one column that reads `a` of each of `sources`, and passes `b`.
fn of(sources: &[&str]) -> Virtual {
    let columns = vec![(name("a"), Regard::Read), (name("b"), Regard::Passed)];
    let sources = sources.iter().map(|source| (name(source), columns.clone()));
    Virtual::new("SELECT a FROM …", vec![name("a")], sources.collect())
}

/// Views that are made one after another, each of what is beside its name.
fn made(views: &[(&str, &[&str])]) -> Virtuals {
    let mut all = Virtuals::default();
    for (version, (called, sources)) in (1..).zip(views) {
        let view = (&name(called), &of(sources));
        all = all.with(view, Instead::Stays, version).unwrap();
    }
    all
}

fn names(views: &Virtuals) -> Vec<&str> {
    views.iter().map(|(name, _)| name.as_str()).collect()
}

/// `v` of a table, `w` of that, and `x` of another table.
fn chain() -> Virtuals {
    made(&[("v", &["t"]), ("w", &["V", "u"]), ("x", &["u"])])
}

#[test]
fn a_view_is_found_whatever_the_case_of_its_letters() {
    let views = made(&[("Orders", &["t"])]);
    for asked in ["Orders", "orders", "ORDERS"] {
        let (found, view) = views.get(&name(asked)).unwrap();
        assert_eq!((found.as_str(), view.since()), ("Orders", 1), "{asked}");
    }
    assert!(views.get(&name("order")).is_none());
}

#[test]
fn who_reads_a_column_is_told_from_who_only_knows_of_it() {
    let views = chain();
    let reader = |table, column: Option<&str>| {
        let column = column.map(name);
        views
            .reader(&name(table), column.as_ref())
            .map(Name::as_str)
    };
    assert_eq!(reader("t", None), Some("v"));
    assert_eq!(reader("T", Some("a")), Some("v"));
    assert_eq!(reader("t", Some("b")), None);
    assert_eq!(reader("v", None), Some("w"));
    assert_eq!(reader("x", None), None);
}

#[test]
fn what_a_view_reads_comes_along_and_who_reads_it_goes_along() {
    let views = chain();
    let read = |of: &str| views.read_by([name(of)]);
    assert_eq!(names(&read("w")), ["v", "w"]);
    assert_eq!(names(&read("v")), ["v"]);
    assert_eq!(names(&read("t")), Vec::<&str>::new());
    assert_eq!(names(&views.without(&name("t"))), ["x"]);
    assert_eq!(names(&views.without(&name("w"))), ["v", "x"]);
    assert_eq!(names(&views.without(&name("u"))), ["v"]);
}

#[test]
fn a_view_is_left_while_all_that_it_reads_is() {
    let views = chain();
    let left = |gone: (&str, Option<&str>)| {
        let gone = (name(gone.0), gone.1.map(name));
        let is_gone = |table: &Name, column: Option<&Name>| {
            *table == gone.0 && (gone.1.is_none() || column == gone.1.as_ref())
        };
        let is_view = |table: &Name| ["v", "V", "w", "x"].contains(&table.as_str());
        let is_there =
            |table: &Name, column: Option<&Name>| !is_view(table) && !is_gone(table, column);
        let left = views.only(is_there, |_| true);
        names(&left).join(" ")
    };
    assert_eq!(left(("z", None)), "v w x");
    assert_eq!(left(("t", None)), "x");
    assert_eq!(left(("t", Some("a"))), "x");
    assert_eq!(left(("t", Some("b"))), "v w x");
    assert_eq!(left(("u", None)), "v");
}

#[test]
fn a_view_that_takes_the_place_of_another_is_known_as_that_was() {
    let views = chain();
    let there = (&name("V"), &of(&["u"]));
    let stays = views.with(there, Instead::Stays, 9);
    assert_eq!(stays, Err(Undeclared::ViewExists(name("v"))));
    let next = views.with(there, Instead::Goes, 9).unwrap();
    assert_eq!(names(&next), ["v", "w", "x"]);
    let (_, view) = next.get(&name("v")).unwrap();
    assert_eq!((view.since(), view.reads(&name("u"), None)), (1, true));
    let mut other = of(&["u"]);
    other.columns = vec![name("b"), name("a")];
    let reshaped = views.with((&name("v"), &other), Instead::Goes, 9);
    assert_eq!(reshaped, Err(Undeclared::Reshaped(name("v"))));
    other.columns = vec![name("a"), name("b")];
    let wider = views.with((&name("v"), &other), Instead::Goes, 9);
    assert!(wider.is_ok(), "it has more columns after those");
}

#[test]
fn no_view_reads_itself() {
    let views = chain();
    let endless = Err(Undeclared::Endless(name("v")));
    for sources in [["v"], ["w"], ["W"]] {
        let view = (&name("v"), &of(&sources));
        assert_eq!(views.with(view, Instead::Goes, 9), endless, "{sources:?}");
    }
    let itself = views.with((&name("y"), &of(&["Y"])), Instead::Stays, 9);
    assert_eq!(itself, Err(Undeclared::Endless(name("y"))));
}

#[test]
fn two_views_whose_names_differ_in_case_alone_are_not_read() {
    let mut views = made(&[("v", &["t"])]);
    let _none = views.0.insert(name("V"), of(&["t"]));
    let mut bytes = Vec::new();
    views.encode(&mut bytes).unwrap();
    assert!(Virtuals::decode(&mut Reader::new(&bytes)).is_err());
}

proptest! {
    #[test]
    fn views_are_read_as_they_were_written(
        views in prop::collection::btree_map(
            "[a-z]{1,4}",
            (
                ".{0,20}",
                prop::collection::vec("[a-z]{1,3}", 0..4),
                prop::collection::btree_map(
                    "[a-z]{1,3}",
                    prop::collection::vec(("[a-z]{1,3}", any::<bool>()), 0..3),
                    0..3,
                ),
                any::<u64>(),
            ),
            0..4,
        ),
    ) {
        let views = views.into_iter().map(|(called, (query, columns, sources, since))| {
            let sources = sources.into_iter().map(|(source, known)| {
                let regard = |is_read| if is_read { Regard::Read } else { Regard::Passed };
                let known = known.into_iter();
                let known = known.map(|(column, is_read)| (name(&column), regard(is_read)));
                (name(&source), known.collect())
            });
            let columns = columns.iter().map(|column| name(column)).collect();
            let view = Virtual { since, ..Virtual::new(&query, columns, sources.collect()) };
            (name(&called), view)
        });
        let views = Virtuals(views.collect());
        let mut bytes = Vec::new();
        views.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        prop_assert_eq!(Virtuals::decode(&mut reader).unwrap(), views);
        prop_assert!(reader.finish().is_ok());
        for end in 0..bytes.len() {
            prop_assert!(Virtuals::decode(&mut Reader::new(&bytes[..end])).is_err());
        }
    }
}
