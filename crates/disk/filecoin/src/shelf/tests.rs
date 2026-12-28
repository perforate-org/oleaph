//! Files are put, found and removed at a made-up provider, which has a made-up
//! chain do it.

mod world;

use std::io;
use std::time::{Duration, UNIX_EPOCH};

use oleaph_vault::{Ranged as _, Vault as _};

use self::world::{Chain, Server, World};
use super::{BATCH, Filecoin, REMOVED, WAITS, is_due};

/// The names in `folder`.
fn names(files: &Filecoin, folder: &str) -> Vec<String> {
    files.names(folder).unwrap()
}

#[test]
fn a_file_is_there_once_it_was_put_and_stays_once_settled() {
    let world = World::new(Chain::Slow);
    let files = world.open();
    assert!(names(&files, "").is_empty(), "no set yet");
    files.settle().unwrap();
    assert_eq!(world.sent(), 0, "there was nothing to add");

    files.put("a/b", "one", b"first").unwrap();
    files.put("a", "two", b"").unwrap();
    assert_eq!(world.sent(), 0);
    assert_eq!(files.get("a/b", "one").unwrap().unwrap(), b"first");
    assert_eq!(names(&files, "a"), ["b", "two"]);
    assert!(names(&world.open(), "a").is_empty(), "the chain knows none");

    files.settle().unwrap();
    assert_eq!(world.sent(), 1, "both at once, with their set");
    files.put("a/b", "three", b"third").unwrap();
    files.settle().unwrap();
    files.settle().unwrap();
    assert_eq!(world.sent(), 2);

    for there in [files, world.open()] {
        assert_eq!(names(&there, "a/b"), ["one", "three"]);
        assert_eq!(there.get("a/b", "three").unwrap().unwrap(), b"third");
        assert_eq!(there.get("a", "two").unwrap().unwrap(), b"");
        assert_eq!(there.get("a", "one").unwrap(), None);
        assert!(there.holds("a", "two").unwrap());
        assert!(!there.holds("a/b", "two").unwrap());
        assert_eq!(
            there.place("a", "two"),
            "filecoin://calibration/4/db: a/two"
        );
    }
}

#[test]
fn a_part_is_read_alone() {
    let files = World::new(Chain::Quick).open();
    files.put("a", "file", b"0123456789").unwrap();
    let part = |start, len| files.part("a", "file", (start, len)).unwrap().unwrap();
    assert_eq!(part(2, 3), b"234");
    assert_eq!(part(8, 5), b"89");
    assert_eq!(part(10, 5), b"");
    assert_eq!(part(2, 0), b"");
    assert_eq!(files.part("a", "none", (0, 1)).unwrap(), None);
}

#[test]
fn what_was_put_last_comes_first() {
    let world = World::new(Chain::Quick);
    let files = world.open();
    files.put("a", "file", b"old").unwrap();
    files.settle().unwrap();
    let old = files.dated("a").unwrap()[0].1;
    files.put("a", "file", b"new").unwrap();
    files.settle().unwrap();
    for there in [&files, &world.open()] {
        assert_eq!(there.get("a", "file").unwrap().unwrap(), b"new");
        assert_eq!(names(there, "a"), ["file"]);
        let new = there.dated("a").unwrap();
        assert_eq!((new.len(), new[0].0.as_str()), (1, "file"));
        assert!(new[0].1 >= old);
        assert!(there.dated("").unwrap().is_empty());
    }
    // The older one leaves with it.
    files.remove("a", "file").unwrap();
    assert!(!files.holds("a", "file").unwrap());
    files.settle().unwrap();
    assert!(names(&world.open(), "a").is_empty());
}

#[test]
fn a_removed_file_is_gone_once_settled() {
    let world = World::new(Chain::Slow);
    let files = world.open();
    for name in ["one", "two", "three"] {
        files.put("a", name, name.as_bytes()).unwrap();
    }
    files.settle().unwrap();
    files.put("a", "four", b"four").unwrap();
    files.put("a", "five", b"five").unwrap();
    for name in ["one", "four", "none"] {
        files.remove("a", name).unwrap();
    }
    assert_eq!(names(&files, "a"), ["five", "three", "two"]);
    assert_eq!(world.sent(), 1);
    files.settle().unwrap();
    assert_eq!(world.sent(), 3, "five was added, and one removed");
    for there in [files, world.open()] {
        assert_eq!(names(&there, "a"), ["five", "three", "two"]);
    }
}

#[test]
fn many_files_are_removed_some_at_a_time() {
    let world = World::new(Chain::Quick);
    let files = world.open();
    let there = REMOVED + 1;
    for number in 0..there {
        files.put("a", &number.to_string(), b"").unwrap();
    }
    files.settle().unwrap();
    let added = world.sent();
    assert_eq!(added, there.div_ceil(BATCH), "as many at once as may be");
    assert_eq!(names(&world.open(), "a").len(), there);
    for number in 0..there {
        files.remove("a", &number.to_string()).unwrap();
    }
    files.settle().unwrap();
    assert_eq!(world.sent(), added + 2);
    assert!(names(&world.open(), "a").is_empty());
}

#[test]
fn files_wait_for_others_but_not_for_long() {
    let moment = WAITS.checked_sub(Duration::from_millis(1)).unwrap();
    assert!(!is_due(BATCH - 1, moment));
    assert!(is_due(BATCH, Duration::ZERO));
    assert!(is_due(1, WAITS));
}

#[test]
fn what_the_chain_said_holds_for_a_moment() {
    let world = World::new(Chain::Quick);
    let files = world.open();
    files.put("a", "file", b"it").unwrap();
    files.settle().unwrap();
    assert_eq!(names(&files, "a"), ["file"]);
    let asked = world.asked();
    assert_eq!(names(&files, "a"), ["file"]);
    assert_eq!(world.asked(), asked);
}

#[test]
fn files_that_the_chain_refuses_are_as_good_as_not_put() {
    let files = World::new(Chain::Refusing).open();
    files.put("a", "file", b"it").unwrap();
    let error = files.settle().unwrap_err();
    assert!(error.to_string().contains("refused the files"), "{error}");
    assert!(names(&files, "a").is_empty());
    files.settle().unwrap();
}

#[test]
fn a_refusal_is_told_in_words() {
    let files = World::new(Chain::Reverting).open();
    files.put("a", "file", b"it").unwrap();
    let error = files.settle().unwrap_err().to_string();
    let why = "too little money is laid aside to pay for it (400 Bad Request chain: failed";
    assert!(error.contains(why), "{error}");
}

#[test]
fn a_chain_that_does_nothing_is_not_waited_for_forever() {
    let files = World::new(Chain::Stuck).open();
    files.put("a", "file", b"it").unwrap();
    let error = files.settle().unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
}

#[test]
fn a_set_that_ended_makes_room_for_another() {
    let world = World::new(Chain::Quick);
    for name in ["one", "two", "three"] {
        let files = world.open();
        assert!(names(&files, "a").is_empty());
        files.put("a", name, b"it").unwrap();
        files.settle().unwrap();
        assert_eq!(names(&world.open(), "a"), [name]);
        world.end();
    }
}

/// Else one of the two would be paid for and never found.
#[test]
fn two_who_make_the_set_at_once_make_the_same() {
    let world = World::new(Chain::Refusing);
    for site in ["db", "db", "other"] {
        let files = world.open_as(&format!("filecoin://calibration/4/{site}"));
        files.put("a", "file", b"it").unwrap();
        let _refused = files.settle().unwrap_err();
    }
    let numbers = world.numbers();
    assert_eq!(numbers[0], numbers[1]);
    assert_ne!(numbers[0], numbers[2]);
}

#[test]
fn a_file_that_changed_there_is_not_taken() {
    let world = World::new(Chain::Quick);
    let files = world.open();
    files.put("a", "file", b"it").unwrap();
    world.spoil();
    let error = files.get("a", "file").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    let place = format!("http://{}/piece/bafk", world.address());
    assert!(error.to_string().starts_with(&place), "{error}");
}

#[test]
fn a_file_that_was_sent_twice_is_put_once() {
    let world = World::new(Chain::Quick);
    world.serve(Server::Again);
    let files = world.open();
    files.put("a", "file", b"it").unwrap();
    assert_eq!(files.get("a", "file").unwrap().unwrap(), b"it");
}

#[test]
fn a_provider_may_know_later_than_the_chain() {
    let world = World::new(Chain::Quick);
    let files = world.open();
    files.put("a", "one", b"").unwrap();
    files.settle().unwrap();
    world.serve(Server::Behind(2));
    files.put("a", "two", b"").unwrap();
    files.settle().unwrap();
    world.serve(Server::Behind(2));
    files.remove("a", "one").unwrap();
    files.settle().unwrap();
    assert_eq!(names(&world.open(), "a"), ["two"]);

    world.serve(Server::Behind(u8::MAX));
    files.remove("a", "two").unwrap();
    let error = files.settle().unwrap_err();
    assert!(error.to_string().contains("404 Not Found"), "{error}");
}

#[test]
fn a_provider_must_give_parts() {
    let world = World::new(Chain::Quick);
    let files = world.open();
    files.put("a", "file", b"it").unwrap();
    world.serve(Server::Whole);
    let error = files.part("a", "file", (0, 1)).unwrap_err();
    assert!(error.to_string().ends_with("it knows no ranges"), "{error}");
}

#[test]
fn a_file_that_the_provider_lost_is_not_there() {
    let world = World::new(Chain::Quick);
    let files = world.open();
    files.put("a", "file", b"it").unwrap();
    files.settle().unwrap();
    world.lose();
    assert_eq!(files.get("a", "file").unwrap(), None);
    assert!(names(&world.open(), "a").is_empty());
}

//= docs/copies.md#copy-to-filecoin
//# Without any key the place is read only.
#[test]
fn without_a_key_files_are_only_read() {
    let world = World::new(Chain::Quick);
    let files = world.open();
    files.put("a", "file", b"it").unwrap();
    files.settle().unwrap();
    let reader = world.reader();
    assert_eq!(reader.get("a", "file").unwrap().unwrap(), b"it");
    for refused in [reader.put("a", "file", b"it"), reader.remove("a", "file")] {
        assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }
    reader.settle().unwrap();
}

#[test]
fn another_set_of_the_same_payer_is_another_place() {
    let world = World::new(Chain::Quick);
    world.open().put("a", "file", b"it").unwrap();
    let files = world.open();
    files.put("a", "file", b"it").unwrap();
    files.settle().unwrap();
    let other = world.open_as("filecoin://calibration/4/other");
    assert!(names(&other, "a").is_empty());
}

#[test]
fn it_is_known_until_when_files_are_paid_for() {
    let world = World::new(Chain::Quick);
    let files = world.open();
    assert_eq!(files.paid().unwrap(), None, "nothing is to be paid");
    world.pay_until(4_354_200);
    let new_year = UNIX_EPOCH.checked_add(Duration::from_secs(1_797_952_380));
    assert_eq!(files.paid().unwrap(), new_year);
}

#[test]
fn no_one_is_asked_before_they_are_needed() {
    let world = World::new(Chain::Quick);
    let files = world.open();
    assert_eq!(world.asked(), 0, "another place may be the one to read");
    assert!(names(&files, "").is_empty());
    assert!(world.asked() > 0);
}
