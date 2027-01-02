//! Entries of indexes, read as of a moment and checked as a change commits.

use std::collections::BTreeMap;

use futures_util::FutureExt as _;
use oleaph_codec::Order;
use oleaph_data::PropertyId;
use oleaph_gql::{
    Catalog, Changes, Draft, Edit, Graph as _, Listing, Mark, Name, Named, Page, Paged, Parsed,
    Phase, Sharing, Sought, Stretch, Value,
};
use oleaph_graph::Vgp;
use oleaph_shard::SpaceId;
use oleaph_storage::{Abort, End, Failure, KeyValue, Span};

use super::rows::Halves;
use super::{Reply, Scripted};
use crate::direct::basis::Unmade;
use crate::direct::snapshot::swept::Sweeping;
use crate::direct::{Basis, Moment, Snapshot, Tries};
use crate::remote::{Sight, Swept};
use crate::shards::Error;

/// The mark of a catalog that has an index, and where the entries of `a…`
/// and of `b…` lie in it.
fn index() -> (Mark, [Stretch; 2]) {
    let person = Named::NodeLabel(Name::new("Person").unwrap());
    let catalog = Catalog::default().learn([&person]).unwrap();
    let label = catalog.node_label(&Name::new("Person").unwrap()).unwrap();
    let held = (label, PropertyId::new(1));
    let name = Name::new("i").unwrap();
    let (building, id) = catalog.index(&name, held, Sharing::Many).unwrap();
    let mark = building.advance(id, Phase::Ready).unwrap().mark();
    let of = |value: &str| Sought::Beginning(Value::Text(value.to_owned()));
    (mark, ["a", "b"].map(|value| of(value).stretch(id).unwrap()))
}

/// The `n`th entry in `stretch`, of so many `bytes`.
fn entry(stretch: &Stretch, n: u8, bytes: usize) -> KeyValue {
    ([&stretch.start[..], &[n]].concat(), vec![n; bytes])
}

/// What an index holds of `a…` and of `b…`, on shards of which the second starts
/// amid the first.
fn cut() -> (Halves, Mark, [Stretch; 2], [Vec<KeyValue>; 2]) {
    let (mark, stretches) = index();
    let [one, two] = &stretches;
    let entries = [
        [1, 2, 3, 4].map(|n| entry(one, n, 200_000)).to_vec(),
        vec![entry(two, 1, 1)],
    ];
    let halves = Halves::cut(entries[0][1].0.clone());
    halves.put(Mark::read_key(), mark.encode());
    for (key, value) in entries.iter().flatten() {
        halves.put(key.clone(), value.clone());
    }
    halves.pass();
    (halves, mark, stretches, entries)
}

#[test]
fn stretches_are_read_a_part_after_another_wherever_they_lie() {
    let (halves, mark, stretches, entries) = cut();
    let whole = Ok(Listing {
        mark,
        entries: entries.to_vec(),
    });
    let read = || {
        let graph = Moment::now(&halves, SpaceId::DEFAULT);
        graph.listing(&stretches).now_or_never().unwrap()
    };
    assert_eq!(read(), whole);
    halves.forget();
    assert_eq!(read(), whole, "once told of the other shard");
    let graph = Moment::now(&halves, SpaceId::DEFAULT);
    let none = graph.listing(&[]).now_or_never().unwrap();
    let alone = Listing {
        mark,
        entries: Vec::new(),
    };
    assert_eq!(none, Ok(alone));
}

#[test]
fn the_first_entries_of_a_span_are_read_wherever_they_lie() {
    let (halves, _, [one, two], [first, second]) = cut();
    let snapshot = Snapshot::now(&halves, SpaceId::DEFAULT);
    let span = Span::new(one.start, End::Before(two.end)).unwrap();
    let all = [first, second].concat();
    for most in [0, 1, 3, 5, 9] {
        let read = snapshot.entries(span.clone(), most).now_or_never().unwrap();
        let wanted = usize::try_from(most).unwrap().min(all.len());
        assert_eq!(read, Ok(all[..wanted].to_vec()), "{most}");
    }
}

#[test]
fn a_page_beside_a_partition_is_read_from_either_end_and_no_further() {
    let partition = Vgp::new(3);
    let place = Mark::key(partition);
    let (mark, [mut stretch, _]) = index();
    let first = stretch.start.clone();
    stretch.start = [&place[..], b"a"].concat();
    stretch.end = [&place[..], b"b"].concat();
    let entries = [1, 2, 3, 4, 5].map(|n| entry(&stretch, n, 200_000));
    let page = |order, most| Page {
        partition,
        stretch: stretch.clone(),
        order,
        most,
    };
    let wanted = [
        page(Order::Ascending, 3),
        page(Order::Descending, 3),
        page(Order::Descending, 9),
        page(Order::Ascending, 0),
    ];
    let up = |most| entries.iter().take(most).cloned().collect::<Vec<_>>();
    let down = |most| entries.iter().rev().take(most).cloned().collect();
    let expected = [up(3), down(3), down(5), up(0)].map(|held| Paged {
        mark,
        entries: held,
    });
    let begin = || {
        let halves = Halves::cut(first.clone());
        halves.put(place.clone(), mark.encode());
        for (key, value) in &entries {
            halves.put(key.clone(), value.clone());
        }
        halves.pass();
        halves
    };
    let halves = begin();
    let graph = Moment::now(&halves, SpaceId::DEFAULT);
    let read = graph.paged(&wanted).now_or_never().unwrap();
    assert_eq!(read, Ok(expected.to_vec()));
    // A change stands on what was read, and on nothing beyond.
    for (n, is_read) in [(0, false), (2, false), (3, true), (9, true)] {
        let again = begin();
        let basis = Basis::now(&again, SpaceId::DEFAULT);
        let last = basis.paged(&wanted[1..2]).now_or_never().unwrap();
        assert!(last.is_ok(), "{last:?}");
        let (key, value) = entry(&stretch, n, 1);
        again.put(key, value);
        let changes = Changes::marking(mark, [Vgp::new(4)]);
        let tries = Tries::default();
        let made = basis.commit(&changes, &tries);
        let made = made.now_or_never().unwrap();
        assert_eq!(made.is_err(), is_read, "{n}: {made:?}");
    }
}

#[test]
fn an_answer_that_is_no_part_of_an_index_fails_the_read() {
    let (_, [one, _]) = index();
    let past = Swept::new(vec![(one.end.clone(), Vec::new())], None);
    let swept = || Sight::Swept(Swept::new(Vec::new(), None));
    for sights in [
        vec![swept(), swept()],
        vec![Sight::Value(None), Sight::Value(None)],
        vec![Sight::Value(None), Sight::Swept(past)],
        vec![Sight::Value(Some(vec![7])), swept()],
    ] {
        let shards = Scripted::new([Reply::AsOf(sights.clone())]);
        let graph = Moment::now(&shards, SpaceId::DEFAULT);
        let read = graph.listing(std::slice::from_ref(&one)).now_or_never();
        assert!(matches!(read.unwrap(), Err(Error::Failed(_))), "{sights:?}");
    }
}

/// Asserts that a change by who read what the index held of `a…` and of `b…`
/// comes to `wanted` when `meanwhile` happens before it commits.
fn assert_changed(
    wanted: &Result<(), Unmade>,
    meanwhile: impl FnOnce(&Halves, &[Stretch; 2]),
    why: &str,
) {
    let (halves, mark, stretches, _) = cut();
    let basis = Basis::now(&halves, SpaceId::DEFAULT);
    let read = basis.listing(&stretches).now_or_never().unwrap();
    assert!(read.is_ok(), "{read:?}");
    meanwhile(&halves, &stretches);
    let changes = Changes::marking(mark, [Vgp::new(3)]);
    let tries = Tries::default();
    let made = basis.commit(&changes, &tries).now_or_never().unwrap();
    assert_eq!(&made.map(drop), wanted, "{why}");
    let marked = halves.holds(&Mark::key(Vgp::new(3)), &mark.encode());
    assert_eq!(marked, wanted.is_ok(), "{why}");
}

#[test]
fn a_change_stands_on_every_entry_that_was_read_and_on_none_besides() {
    let outrun = Err(Unmade::Outrun(Error::Contended));
    assert_changed(&Ok(()), |_, _| (), "nothing happens");
    for n in [0, 9] {
        let more = |halves: &Halves, [one, _]: &[Stretch; 2]| {
            let (key, value) = entry(one, n, 1);
            halves.put(key, value);
        };
        assert_changed(&outrun, more, "one more, on either shard");
    }
    let marked = |halves: &Halves, _: &[Stretch; 2]| {
        halves.put(Mark::read_key(), index().0.encode());
    };
    assert_changed(&outrun, marked, "the mark was read");
    let beside = |halves: &Halves, [_, two]: &[Stretch; 2]| {
        halves.put(two.end.clone(), Vec::new());
    };
    assert_changed(&Ok(()), beside, "it was not read");
}

#[test]
fn a_change_stands_on_which_partitions_hold_something() {
    let begin = || {
        let halves = Halves::new();
        for vgp in [1, 9, 9] {
            let _node = halves.node(vgp, 0);
        }
        halves.pass();
        halves
    };
    let mark = index().0;
    for (vgp, is_new) in [(1, false), (9, false), (5, true), (10, true)] {
        let halves = begin();
        let basis = Basis::now(&halves, SpaceId::DEFAULT);
        let read = basis.partitions().now_or_never().unwrap();
        assert_eq!(read, Ok([1, 9].map(Vgp::new).to_vec()), "on both shards");
        let _another = halves.node(vgp, 0);
        let changes = Changes::marking(mark, [Vgp::new(3)]);
        let made = basis.commit(&changes, &Tries::default()).now_or_never();
        assert_eq!(made.unwrap().is_err(), is_new, "{vgp}");
    }
}

#[test]
fn a_query_that_adds_vertices_asks_what_room_there_is_for_them() {
    let labels = Named::NodeLabel(Name::new("Person").unwrap());
    let catalog = Catalog::default().learn([&labels]).unwrap();
    let parsed = Parsed::gql("INSERT (:Person), (:Person)").unwrap();
    let edit = Edit::new(&parsed, &catalog, &BTreeMap::new()).unwrap();
    let shards = Scripted::default();
    let graph = Basis::now(&shards, SpaceId::DEFAULT);
    let edited = Draft::of(&graph, &catalog).run(&edit).now_or_never();
    let draft = edited.unwrap().unwrap().into_draft();
    let changes = draft.conclude().now_or_never().unwrap().unwrap();
    assert_eq!(changes.added.len(), 2);
    assert!(shards.calls.lock().is_empty(), "nothing to read so far");
    let made = graph.commit(&changes, &Tries::default()).now_or_never();
    assert!(made.unwrap().is_err(), "no shard answers");
    let asked = format!("{:?}", shards.calls.lock().first());
    assert!(asked.contains("Room("), "{asked}");
}

#[test]
fn values_are_read_in_the_order_of_their_keys_wherever_they_lie() {
    let halves = Halves::cut(b"b".to_vec());
    let long = |key: &[u8]| key.repeat(200);
    for key in [b"a", b"c"] {
        halves.put(key.to_vec(), long(key));
    }
    halves.pass();
    let basis = Basis::now(&halves, SpaceId::DEFAULT);
    let keys = [b"c", b"b", b"a"].map(|key| key.to_vec());
    let read = basis.values(keys.to_vec()).now_or_never().unwrap();
    let held = [Some(long(b"c")), None, Some(long(b"a"))];
    assert_eq!(read, Ok(held.to_vec()));
    let snapshot = Snapshot::now(&halves, SpaceId::DEFAULT);
    for (most, found) in [(400, Some(held.to_vec())), (399, None), (199, None)] {
        let within = snapshot.values_within(keys.to_vec(), most);
        assert_eq!(within.now_or_never(), Some(Ok(found)), "{most}");
    }
    let one = |key: &[u8]| basis.value(key).now_or_never().unwrap();
    assert_eq!([one(b"b"), one(b"c")], [Ok(None), Ok(held[0].clone())]);
}

#[test]
fn nothing_is_asked_for_a_page_that_has_nothing() {
    let (_mark, [some, _other]) = index();
    let bare = Stretch::default();
    for (stretch, most, asked) in [(&some, 1, 1), (&some, 0, 0), (&bare, 1, 0)] {
        let page = Page {
            partition: Vgp::new(0),
            stretch: stretch.clone(),
            order: Order::Descending,
            most,
        };
        assert_eq!(Sweeping::paged(&[page]).looks().len(), asked);
    }
}

#[test]
fn what_a_shard_finds_too_much_is_no_error_while_fewer_may_be_asked_for() {
    let much = || Abort::Failed(Failure::TooMuch(9));
    let read = |most| {
        let shards = Scripted::new([Reply::Refused(much())]);
        let snapshot = Snapshot::now(&shards, SpaceId::DEFAULT);
        let keys = vec![b"a".to_vec()];
        snapshot.values_within(keys, most).now_or_never().unwrap()
    };
    assert_eq!(read(8), Ok(None));
    for all in [1 << 30, usize::MAX] {
        assert_eq!(read(all), Err(Error::Refused(much())));
    }
}
