//! Shards that a steward has emptied.

use oleaph_meta::tenants::emptying;

use super::*;

/// Has the steward ask that no space stays on `shard`.
fn empty(directory: &mut Side, shard: ShardId) -> Settled {
    directory.settle(&steward(), Ask::Empty(shard).to_bytes().unwrap(), None)
}

/// Lets `sides` tell of `minute`.
fn tells_of<const N: usize>(sides: [&mut Side; N], minute: u64) {
    for side in sides {
        side.clock = seconds(minutes(minute.saturating_add(1)));
    }
}

/// What `EAST` and `WEST` take, as `directory` says.
fn takes(directory: &Side) -> [Taking; 2] {
    let sharers = Tenants::sharers(directory.ledger.kv()).unwrap();
    let sharers: [_; 2] = sharers.try_into().unwrap();
    assert_eq!(sharers.map(|(shard, _)| shard), [EAST, WEST], "both share");
    sharers.map(|(_, taking)| taking)
}

//= docs/shared-shards.md#empty-a-shard
//# No new space goes to shard 91 after that.
#[test]
fn a_shard_that_is_to_be_empty_takes_no_space_until_it_is_shared_again() {
    let [mut directory, east, _] = laden();
    let mine = ask(&mut directory, &Ask::Empty(EAST), None);
    assert!(refusal(&mine).contains("no steward"), "{mine:?}");
    done(&empty(&mut directory, EAST));
    assert_eq!(takes(&directory), [Taking::Nothing, Taking::Any]);
    let shut = "s3 is being emptied";
    assert_eq!(refusal(&empty(&mut directory, EAST)), shut);
    let opened = ["toys", "tool"].map(|name| opens(&mut directory, name));
    assert_eq!(opened, [WEST; 2], "though it has more");
    let moved = Ask::Move(GAME, EAST).to_bytes().unwrap();
    assert_eq!(refusal(&directory.settle(&steward(), moved, None)), shut);
    is_old(&weigh(&mut directory, &east));

    done(&empty(&mut directory, WEST));
    let homeless = ask(&mut directory, &Ask::Open("yard".parse().unwrap()), None);
    assert_eq!(refusal(&homeless), "no shard takes spaces");

    done(&share(&mut directory, EAST));
    assert_eq!(takes(&directory), [Taking::Any, Taking::Nothing]);
    assert_eq!(opens(&mut directory, "yard"), EAST);
    let again = share(&mut directory, EAST);
    assert_eq!(refusal(&again), "s3 is shared already");
}

#[test]
fn a_shard_that_nobody_shares_is_not_emptied() {
    let (mut directory, mut east) = sides();
    assert_eq!(opens(&mut directory, "shop"), EAST);
    run(&directory, &mut east, 0);
    assert_eq!(refusal(&empty(&mut directory, WEST)), "s4 is not shared");
    done(&reserve(&mut directory, SHOP, EAST));
    let own = empty(&mut directory, EAST);
    assert_eq!(refusal(&own), "s3 is reserved for t1");
}

//= docs/shared-shards.md#empty-a-shard
//# The directory's nodes move those that are there to the other shared shards,
//# many at a time, but fill none of these to 80% or more.
#[test]
fn many_spaces_leave_at_a_time_as_far_as_there_is_room() {
    let [mut directory, mut east, mut west] = laden();
    done(&empty(&mut directory, EAST));
    tells_of([&mut east, &mut west], 7);
    done(&unload(&mut directory, (&east, &west), BLOG));
    assert!(matches!(
        Tenants::listed(directory.ledger.kv(), BLOG).unwrap().unwrap().phase(),
        Phase::Moving(to) if to.to() == WEST
    ));
    done(&unload(&mut directory, (&east, &west), SHOP));
    // 240 bytes are pledged, and it holds 660.
    stays(&unload(&mut directory, (&east, &west), NEWS), NEWS);
    tells_of([&mut east, &mut west], 10);
    stays(&unload(&mut directory, (&east, &west), NEWS), NEWS);
    // Those that went there show in what it says by then.
    tells_of([&mut east, &mut west], 11);
    done(&unload(&mut directory, (&east, &west), NEWS));
}

#[test]
fn a_space_leaves_on_what_both_say_of_the_same_time_alone() {
    let [mut directory, mut east, mut west] = laden();
    done(&empty(&mut directory, EAST));
    for (here, there, is_same) in [(7, 9, false), (9, 7, false), (7, 8, true)] {
        tells_of([&mut east], here);
        tells_of([&mut west], there);
        let settled = unload(&mut directory, (&east, &west), SHOP);
        if is_same {
            done(&settled);
        } else {
            stays(&settled, SHOP);
        }
    }
    // What it said before the last word that went by it may leave some out.
    tells_of([&mut east, &mut west], 7);
    stays(&unload(&mut directory, (&east, &west), BLOG), BLOG);
    let without = ask(&mut directory, &Ask::Unload(BLOG, WEST), None);
    stays(&without, BLOG);
    tells_of([&mut east, &mut west], 8);
    done(&unload(&mut directory, (&east, &west), BLOG));
}

#[test]
fn a_space_leaves_for_no_shard_that_another_went_to_uncounted() {
    let [mut directory, mut east, mut west] = laden();
    done(&unload(&mut directory, (&east, &west), SHOP));
    done(&empty(&mut directory, EAST));
    stays(&unload(&mut directory, (&east, &west), BLOG), BLOG);
    tells_of([&mut east, &mut west], 4);
    stays(&unload(&mut directory, (&east, &west), BLOG), BLOG);
    tells_of([&mut east, &mut west], 5);
    done(&unload(&mut directory, (&east, &west), BLOG));
}

#[test]
fn what_was_pledged_before_another_went_uncounted_is_no_measure() {
    let [mut directory, mut east, mut west] = laden();
    done(&empty(&mut directory, EAST));
    tells_of([&mut east, &mut west], 7);
    done(&unload(&mut directory, (&east, &west), BLOG));
    done(&share(&mut directory, EAST));
    tells_of([&mut east, &mut west], 11);
    done(&unload(&mut directory, (&east, &west), NEWS));
    done(&empty(&mut directory, EAST));
    stays(&unload(&mut directory, (&east, &west), SHOP), SHOP);
}

#[test]
fn no_space_is_moved_to_a_shard_that_is_to_be_empty() {
    let [mut directory, east, west] = laden();
    done(&empty(&mut directory, WEST));
    stays(&unload(&mut directory, (&east, &west), SHOP), SHOP);
    done(&empty(&mut directory, EAST));
    stays(&unload(&mut directory, (&east, &west), SHOP), SHOP);
}

#[test]
fn a_shard_that_is_to_be_empty_relieves_none() {
    let (mut directory, east, west) = strained(30, 18);
    done(&empty(&mut directory, WEST));
    unrelieved(&relieve(&mut directory, &east, &west));
}

//= docs/shared-shards.md#empty-a-shard
//# The directory's nodes move those that are there to the other shared shards,
//# many at a time, but fill none of these to 80% or more.
#[test]
fn those_that_leave_are_spread_over_where_there_is_room() {
    let [_, east, west] = laden();
    let [(_, giver), (_, idle)] = burdens(&east, &west);
    let north = ShardId::new(5);
    let half = idle.with(500, giver);
    let held = [(BLOG, 40), (NEWS, 660), (SHOP, 200), (GAME, 90)];
    let goes = emptying::spread(&held, giver, &[(WEST, idle), (north, half)]);
    assert_eq!(
        goes,
        [(NEWS, WEST), (SHOP, north), (GAME, WEST), (BLOG, north)]
    );
    let full = emptying::spread(
        &held[..1],
        giver,
        &[(WEST, idle.with(790, giver)), (north, half)],
    );
    assert_eq!(full, [(BLOG, north)], "where there is room");
    let tight = emptying::spread(&held, giver, &[(WEST, idle.with(700, giver))]);
    assert_eq!(tight, [(GAME, WEST)], "the largest that fits");
    assert_eq!(emptying::spread(&held, giver, &[]), []);
}
