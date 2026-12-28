use std::collections::BTreeSet;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use proptest::prelude::*;

use super::layout::{Group, Layout};
use super::{BadRoom, KEEPERS, KEEPERS_END, Keeper, Layouts, Room, decode, encode, key};

pub(crate) fn keepers() -> impl Strategy<Value = Keeper> {
    let place = prop::option::of((0_u8..3, 0_u8..3));
    (any::<u64>(), 1..=u32::MAX, place).prop_map(|(node, room, place)| {
        let place = place.map(|(region, center)| format!("r{region}/d{center}").parse().unwrap());
        Keeper::new(NodeId::new(node), Room::new(room).unwrap(), place)
    })
}

/// Node `id` with `room` GiB, at `place`, or nowhere it says when empty.
fn keeper(id: u64, room: u32, place: &str) -> Keeper {
    let place = (!place.is_empty()).then(|| place.parse().unwrap());
    Keeper::new(NodeId::new(id), Room::new(room).unwrap(), place)
}

/// `count` nodes of the same room that say nothing of where they stand.
fn alike(count: u64) -> Vec<Keeper> {
    (1..=count).map(|id| keeper(id, 100, "")).collect()
}

fn ids(nodes: impl IntoIterator<Item = u64>) -> BTreeSet<NodeId> {
    nodes.into_iter().map(NodeId::new).collect()
}

fn next(layouts: &Layouts, keepers: &[Keeper]) -> Layouts {
    layouts.next(keepers, &BTreeSet::new()).unwrap()
}

fn first(keepers: &[Keeper]) -> Layouts {
    next(&Layouts::default(), keepers)
}

/// How many seats `after` gives to others than `before` does.
fn moved(before: &Layouts, after: &Layouts) -> usize {
    let (before, after) = (before.now().unwrap(), after.now().unwrap());
    let seats = |layout: &Layout| -> Vec<NodeId> {
        Group::all()
            .flat_map(|group| layout.seats(group).to_vec())
            .collect()
    };
    let pairs = seats(before).into_iter().zip(seats(after));
    pairs.filter(|(one, other)| one != other).count()
}

/// The most seats of a group on nodes for which `zone` says the same.
fn most_in<T: Ord>(layout: &Layout, zone: impl Fn(u64) -> T) -> usize {
    let most = Group::all().map(|group| {
        let zones: Vec<T> = layout
            .seats(group)
            .iter()
            .map(|node| zone(node.get()))
            .collect();
        zones
            .iter()
            .map(|one| zones.iter().filter(|other| *other == one).count())
            .max()
            .unwrap()
    });
    most.max().unwrap()
}

#[test]
fn room_is_a_number_of_gib() {
    assert_eq!("20".parse(), Ok(Room::new(20).unwrap()));
    assert_eq!("0".parse::<Room>(), Err(BadRoom));
    assert_eq!("20 GiB".parse::<Room>(), Err(BadRoom));
    assert_eq!(Room::new(0), None);
    assert_eq!(Room::new(20).unwrap().to_string(), "20 GiB");
}

#[test]
fn a_keepers_record_names_its_node() {
    let one = keeper(2, 20, "tokyo/tokyo-1");
    let at = key(one.node());
    assert_eq!(at, b"keeper/\0\0\0\0\0\0\0\x02");
    assert!(at.as_slice() >= KEEPERS && at.as_slice() < KEEPERS_END);
    let value = one.value().unwrap();
    assert_eq!(Keeper::from_record(&at, &value), Ok(one));
    assert_eq!(
        Keeper::from_record(b"keeper/\x02", &value),
        Err(DecodeError::Invalid)
    );
    let longer = [value.as_slice(), &[0]].concat();
    assert_eq!(
        Keeper::from_record(&at, &longer),
        Err(DecodeError::Trailing)
    );
    assert_eq!(
        Keeper::from_record(&at, &[0, 0, 0, 0, 0]),
        Err(DecodeError::Invalid),
        "no room"
    );
    assert_eq!(
        Keeper::from_record(&at, &[1, 0, 0, 0, 2]),
        Err(DecodeError::Tag(2))
    );
}

//= docs/storage.md#where-chunks-are-stored-in-a-cft-space
//# The leader picks a code by the number of such nodes
#[test]
fn the_code_goes_by_how_many_keepers_there_are() {
    let code = |keepers| Layout::code_for(keepers).map(|code| code.to_string());
    assert_eq!(code(2), None);
    for (keepers, wanted) in [(3, "1+2"), (5, "1+2"), (6, "4+2"), (8, "4+2"), (9, "6+3")] {
        assert_eq!(code(keepers).as_deref(), Some(wanted), "{keepers}");
    }
    for (keepers, wanted) in [(13, "6+3"), (14, "10+4"), (1000, "10+4")] {
        assert_eq!(code(keepers).as_deref(), Some(wanted), "{keepers}");
    }
}

#[test]
fn two_keepers_get_no_layout() {
    assert_eq!(Layouts::default().next(&alike(2), &BTreeSet::new()), None);
    let three = first(&alike(3));
    let gone = next(&three, &alike(2));
    assert_eq!((gone.now(), gone.before()), (None, three.now()));
    assert_eq!(gone.version(), 2);
}

#[test]
fn keepers_alike_get_alike_shares_and_seats() {
    let layouts = first(&alike(7));
    let layout = layouts.now().unwrap();
    let shares: Vec<usize> = layout.shares().into_values().collect();
    assert_eq!(shares.iter().sum::<usize>(), 6 * 256);
    assert!(
        shares.iter().all(|share| (219..=220).contains(share)),
        "{shares:?}"
    );
    // Each reads as many first pieces as another, more or less.
    for id in 1..=7 {
        let data =
            Group::all().filter(|group| layout.seats(*group)[..4].contains(&NodeId::new(id)));
        let data = data.count();
        assert!((120..=175).contains(&data), "node {id}: {data}");
    }
}

#[test]
fn shares_go_by_room() {
    let mut nodes = alike(8);
    nodes[0] = keeper(1, 50, "");
    let layouts = first(&nodes);
    let shares = layouts.now().unwrap().shares();
    // 1,536 seats over 750 GiB.
    assert!((101..=103).contains(&shares[&NodeId::new(1)]), "{shares:?}");
    assert!((204..=206).contains(&shares[&NodeId::new(2)]), "{shares:?}");
}

#[test]
fn a_node_takes_one_seat_of_a_group_at_most_whatever_its_room() {
    let mut nodes = alike(3);
    nodes[0] = keeper(1, 10_000, "");
    let layouts = first(&nodes);
    let shares = layouts.now().unwrap().shares();
    assert_eq!(shares.into_values().collect::<Vec<_>>(), [256, 256, 256]);
}

//= docs/storage.md#where-chunks-are-stored-in-a-cft-space
//# no more of them share a region or a data center than may be lost
#[test]
fn a_region_holds_no_more_than_may_be_lost() {
    let place = |id: u64| ["tokyo/a", "osaka/a", "osaka/b"][usize::try_from(id % 3).unwrap()];
    let nodes: Vec<Keeper> = (1..=9).map(|id| keeper(id, 100, place(id))).collect();
    // 6+3 on two regions cannot outlast one of them, but can each data
    // center.
    let layouts = first(&nodes);
    assert_eq!(most_in(layouts.now().unwrap(), place), 3);
}

#[test]
fn a_region_holds_as_much_as_may_be_lost() {
    // Four of the eight nodes stand in one region: alike, they would hold
    // three pieces of each chunk.
    let place = |id| {
        if id <= 4 {
            "a/a"
        } else if id <= 6 {
            "b/b"
        } else {
            "c/c"
        }
    };
    let keepers: Vec<Keeper> = (1..=8).map(|id| keeper(id, 100, place(id))).collect();
    let layouts = first(&keepers);
    assert_eq!(most_in(layouts.now().unwrap(), place), 2);
}

#[test]
fn a_region_comes_before_a_data_center() {
    let at = |id: u64, names: &[&'static str]| {
        let at = usize::try_from(id).unwrap() % names.len();
        names[at]
    };
    let region = |id: u64| at(id, &["tokyo", "osaka", "nagoya"]);
    let nodes: Vec<Keeper> = (1..=12)
        .map(|id| keeper(id, 100, &format!("{}/{}", region(id), at(id, &["a", "b"]))))
        .collect();
    let layouts = first(&nodes);
    assert_eq!(most_in(layouts.now().unwrap(), region), 3);
}

#[test]
fn keepers_in_one_place_are_seated_all_the_same() {
    let nodes: Vec<Keeper> = (1..=6).map(|id| keeper(id, 100, "tokyo/a")).collect();
    assert_eq!(first(&nodes).now().unwrap().shares().len(), 6);
}

#[test]
fn a_new_keeper_takes_its_share_and_no_other_seat_moves() {
    let seven = first(&alike(7));
    let eight = next(&seven, &alike(8));
    assert_eq!(eight.now().unwrap().shares()[&NodeId::new(8)], 192);
    assert_eq!(moved(&seven, &eight), 192);
    assert_eq!(eight.before(), seven.now());
    assert_eq!(eight.next(&alike(8), &BTreeSet::new()), None, "settled");
}

#[test]
fn a_silent_keeper_is_replaced_and_its_code_stays() {
    let seven = first(&alike(7));
    let without = seven.next(&alike(7), &ids([3])).unwrap();
    let layout = without.now().unwrap();
    assert_eq!(layout.code().to_string(), "4+2");
    assert!(!layout.shares().contains_key(&NodeId::new(3)));
    assert_eq!(
        moved(&seven, &without),
        seven.now().unwrap().shares()[&NodeId::new(3)]
    );
    // Five cannot hold six pieces: the silent keep their seats.
    let all = without.next(&alike(7), &BTreeSet::new());
    assert!(all.is_some());
    assert_eq!(without.next(&alike(7), &ids([3, 4])), all);
}

#[test]
fn a_keeper_too_small_for_a_seat_comes_and_goes_unnoticed() {
    let six: Vec<Keeper> = (1..=6).map(|id| keeper(id, 257, "")).collect();
    let layouts = first(&[six.as_slice(), &[keeper(7, 1, "")]].concat());
    let shares = layouts.now().unwrap().shares();
    assert!(!shares.contains_key(&NodeId::new(7)));
    assert_eq!(layouts.next(&six, &BTreeSet::new()), None);
}

#[test]
fn seats_keep_their_pieces_apart_from_those_of_another_code() {
    let five = first(&alike(5));
    let six = next(&five, &alike(6));
    let layout = six.now().unwrap();
    assert_eq!((layout.code().data(), layout.shares().len()), (4, 6));
}

#[test]
fn layouts_follow_one_another() {
    let one = first(&alike(3));
    let two = next(&one, &alike(4));
    assert!(one.follows(&Layouts::default()) && two.follows(&one));
    assert!(!two.follows(&Layouts::default()) && !one.follows(&one));
    let shown = [Layouts::default(), one, two].map(|layouts| layouts.to_string());
    assert_eq!(
        shown,
        ["whole at layout 0", "1+2 at layout 1", "1+2 at layout 2"]
    );
}

#[test]
fn a_damaged_layout_is_refused() {
    let record = first(&alike(3)).record().unwrap();
    assert_eq!(Layouts::from_record(None), Ok(Layouts::default()));
    let broken = |at: usize, byte: u8| {
        let mut record = record.clone();
        record[at] = byte;
        Layouts::from_record(Some(&record))
    };
    // version u64, now u8, data u8, spare u8, count u16, three nodes, seats.
    assert_eq!(broken(8, 2), Err(DecodeError::Tag(2)));
    assert_eq!(broken(9, 0), Err(DecodeError::Invalid), "no data");
    assert_eq!(
        broken(13, 9),
        Err(DecodeError::Invalid),
        "nodes out of order"
    );
    let seat = |at: usize| u16::from_le_bytes([record[37 + 2 * at], record[38 + 2 * at]]);
    let other = u8::try_from(seat(1)).unwrap();
    assert_eq!(
        broken(37, other),
        Err(DecodeError::Invalid),
        "twice in a group"
    );
    assert_eq!(broken(37, 3), Err(DecodeError::Invalid), "no such node");
    let longer = [record.as_slice(), &[0]].concat();
    assert_eq!(
        Layouts::from_record(Some(&longer)),
        Err(DecodeError::Trailing)
    );
}

#[test]
fn keepers_are_read_in_order_and_once() {
    let wire = |keepers: &[Keeper]| {
        let mut out = u32::try_from(keepers.len()).unwrap().to_le_bytes().to_vec();
        for keeper in keepers {
            keeper.encode(&mut out).unwrap();
        }
        out
    };
    let read = |keepers: &[Keeper]| decode(&mut Reader::new(&wire(keepers)));
    let [one, two] = [keeper(1, 5, ""), keeper(2, 7, "tokyo/a")];
    let both = [one.clone(), two.clone()];
    let kept = read(&both).unwrap();
    assert!(kept.values().eq(&both));
    let mut out = Vec::new();
    encode(&kept, &mut out).unwrap();
    assert_eq!(out, wire(&both));
    assert_eq!(read(&[two, one.clone()]), Err(DecodeError::Invalid));
    assert_eq!(read(&[one.clone(), one]), Err(DecodeError::Invalid));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn layouts_seat_whoever_comes_and_goes(
        rooms in prop::collection::vec((1_u32..1000, 0_u8..4), 3..16),
        gone in any::<prop::sample::Index>(),
    ) {
        let nodes: Vec<Keeper> = (1..)
            .zip(&rooms)
            .map(|(id, (room, place))| keeper(id, *room, &format!("r{place}/d")))
            .collect();
        let layouts = first(&nodes);
        let layout = layouts.now().unwrap();
        prop_assert_eq!(layout.code(), Layout::code_for(nodes.len()).unwrap());
        prop_assert_eq!(Layouts::from_record(Some(&layouts.record().unwrap())), Ok(layouts.clone()));
        prop_assert_eq!(layouts.next(&nodes, &BTreeSet::new()), None, "settled");
        let mut fewer = nodes;
        let gone = fewer.remove(gone.index(fewer.len()));
        let after = layouts.next(&fewer, &BTreeSet::new());
        // One that had no seat, for how little it offers, leaves none.
        prop_assert_eq!(after.is_some(), layout.shares().contains_key(&gone.node()));
    }

    #[test]
    fn keepers_roundtrip(keeper in keepers()) {
        let mut out = Vec::new();
        keeper.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        prop_assert_eq!(Keeper::decode(&mut reader), Ok(keeper.clone()));
        prop_assert_eq!(reader.finish(), Ok(()));
        let value = keeper.value().unwrap();
        prop_assert_eq!(Keeper::from_record(&key(keeper.node()), &value), Ok(keeper));
    }
}
