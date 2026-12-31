use std::ops::Bound;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread;
use std::time::Duration;

use oleaph_storage::{Deadline, Version, Witness as _, Working as _};

use super::Shelf;
use crate::reads::Recorder;
use crate::results::Name;
use crate::tests::labels;
use crate::underway::Whose;
use crate::watches::{Noting, Watches};

fn shelf(watches: &Arc<Watches>, version: u64, whole: Option<&Arc<Recorder>>) -> Shelf {
    let seen = (Version::new(version), Deadline::from_millis(version));
    Shelf::new(Arc::clone(watches), b"app".to_vec(), seen, whole.cloned())
}

/// Has `version` change what `change` notes.
fn note(watches: &Watches, version: u64, change: impl FnOnce(&mut Noting<'_>)) {
    if let Some(mut noting) = watches.noting(Version::new(version)) {
        change(&mut noting);
        noting.done(Deadline::from_millis(version));
    }
}

fn write(watches: &Watches, version: u64, key: &[u8]) {
    note(watches, version, |noting| noting.key(key));
}

/// Begins to work out `question`.
fn begin(shelf: &Shelf, question: &[u8]) {
    assert_eq!(shelf.recall(question), None);
}

/// Whether `shelf` finds `question`. It gives up the work on one that is not
/// there.
fn finds(shelf: &Shelf, question: &[u8]) -> bool {
    let is_there = shelf.recall(question).is_some();
    if !is_there {
        shelf.end(question, None);
    }
    is_there
}

/// Works out `outer`, which reads `a` and `d` and is made of `inner`, which
/// reads `b`; the call reads `c` and `e` beside.
fn work(shelf: &Shelf) {
    shelf.key(b"c");
    begin(shelf, b"outer");
    shelf.key(b"a");
    begin(shelf, b"inner");
    shelf.key(b"b");
    shelf.expires(Deadline::from_millis(9));
    shelf.end(b"inner", Some((b"i"[..].into(), 1)));
    shelf.key(b"d");
    shelf.end(b"outer", Some((b"o"[..].into(), 1)));
    shelf.key(b"e");
}

/// Whether the inner and the outer one are there at `version`.
fn found(watches: &Arc<Watches>, version: u64) -> [bool; 2] {
    let shelf = shelf(watches, version, None);
    [b"inner", b"outer"].map(|question| finds(&shelf, question))
}

//= docs/queries.md#answers-that-are-kept
//# The first change to anything that the query read drops it
#[test]
fn a_result_is_made_of_what_was_read_for_it() {
    for (key, stay) in [
        (b"a", [true, false]),
        (b"b", [false, false]),
        (b"c", [true, true]),
        (b"d", [true, false]),
        (b"e", [true, true]),
    ] {
        let watches = Arc::default();
        work(&shelf(&watches, 1, None));
        assert_eq!(found(&watches, 1), [true, true]);
        write(&watches, 2, key);
        assert_eq!(found(&watches, 2), stay, "{key:?}");
    }
}

#[test]
fn a_result_is_made_of_the_stretches_that_were_read_for_it() {
    let is_kept_past = |change: &dyn Fn(&mut Noting<'_>)| {
        let watches = Arc::default();
        let first = shelf(&watches, 1, None);
        begin(&first, b"once");
        first.keys(Bound::Included(b"b"), Bound::Excluded(b"d"));
        first.spots(labels(1));
        first.end(b"once", Some((b"r"[..].into(), 1)));
        note(&watches, 2, change);
        finds(&shelf(&watches, 2, None), b"once")
    };
    assert!(!is_kept_past(&|noting| noting.key(b"c")));
    assert!(is_kept_past(&|noting| noting.key(b"d")));
    assert!(!is_kept_past(&|noting| noting.spots(&labels(1))));
    assert!(is_kept_past(&|noting| noting.spots(&labels(2))));
}

#[test]
fn a_result_goes_when_that_within_it_does() {
    let watches = Arc::default();
    work(&shelf(&watches, 1, None));
    assert_eq!(found(&watches, 8), [true, true]);
    assert_eq!(found(&watches, 10), [false, false]);
}

#[test]
fn a_result_that_was_found_is_read_by_what_is_made_of_it() {
    let watches = Arc::default();
    work(&shelf(&watches, 1, None));
    let another = shelf(&watches, 1, None);
    begin(&another, b"another");
    assert!(another.recall(b"inner").is_some());
    another.end(b"another", Some((b"n"[..].into(), 1)));
    let is_there = |version| finds(&shelf(&watches, version, None), b"another");
    assert!(is_there(8));
    assert!(!is_there(10), "a value of the inner one is gone");
    write(&watches, 2, b"b");
    assert!(!is_there(2));
}

#[test]
fn whoever_wants_to_know_all_is_told_all() {
    let watches = Arc::default();
    let whole = Arc::new(Recorder::default());
    let recorded = |work: &dyn Fn(&Shelf)| {
        work(&shelf(&watches, 1, Some(&whole)));
        let recorded = whole.recorded();
        let mut keys = [b"a", b"b", b"c", b"d", b"e"].to_vec();
        keys.retain(|key| recorded.reads.looked_keys().looks_at(&key.to_vec().into()));
        (keys, recorded.until)
    };
    let until = Some(Deadline::from_millis(9));
    let all = [b"a", b"b", b"c", b"d", b"e"].to_vec();
    assert_eq!(recorded(&work), (all, until), "as it is worked out");
    let find = |shelf: &Shelf| assert!(shelf.recall(b"outer").is_some());
    let kept = [b"a", b"b", b"d"].to_vec();
    assert_eq!(recorded(&find), (kept, until), "as it is found");
}

#[test]
fn a_result_that_was_given_up_is_not_kept() {
    let watches = Arc::default();
    let given_up = shelf(&watches, 1, None);
    begin(&given_up, b"inner");
    given_up.end(b"inner", None);
    assert_eq!(found(&watches, 1), [false, false]);
}

/// What `run` does on a thread of its own, once it is done.
fn apart<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (done, doing) = channel();
    let _thread = thread::spawn(move || done.send(run()));
    doing
}

/// What comes of `doing`, which nothing holds up any more.
fn ended<T>(doing: &Receiver<T>) -> T {
    let ended = doing.recv_timeout(Duration::from_secs(10));
    ended.expect("it waits for nobody")
}

/// Waits until `asking`, which asks for `question`, waits for the work on it.
fn is_waited_for<T>(watches: &Watches, question: &[u8], asking: &Receiver<T>) {
    let name = Name::new(b"app".to_vec(), question);
    let seen = (Version::ZERO, Deadline::ZERO);
    let Whose::Another(work) = watches.whose(&name, seen) else {
        panic!("nobody works it out");
    };
    while work.waited_for() == 0 {
        assert_eq!(asking.try_recv().err(), Some(TryRecvError::Empty));
        thread::yield_now();
    }
}

/// What a call that sees `version` learns of `once`, which one that sees 1
/// begins before and ends by `end` when the other waits for it.
fn meanwhile(version: u64, end: impl FnOnce(&Arc<Watches>, Shelf)) -> Option<Arc<[u8]>> {
    let watches = Arc::default();
    let first = shelf(&watches, 1, None);
    begin(&first, b"once");
    first.key(b"a");
    let whole = Arc::new(Recorder::default());
    let second = shelf(&watches, version, Some(&whole));
    let asking = apart(move || second.recall(b"once"));
    is_waited_for(&watches, b"once", &asking);
    end(&watches, first);
    let learnt = ended(&asking);
    let reads = whole.recorded().reads;
    let has_read = reads.looked_keys().looks_at(&b"a".to_vec().into());
    assert_eq!(
        has_read,
        learnt.is_some(),
        "it is told what that is made of"
    );
    learnt
}

#[test]
fn whoever_asks_for_what_is_worked_out_waits_for_it() {
    let result: Arc<[u8]> = b"r"[..].into();
    let done = |shelf: &Shelf| shelf.end(b"once", Some((Arc::clone(&result), 1)));
    for version in [1, 2] {
        let learnt = meanwhile(version, |_, first| done(&first));
        assert_eq!(learnt.as_ref(), Some(&result), "{version}");
    }
    let changed = |watches: &Arc<Watches>, first: Shelf| {
        write(watches, 2, b"a");
        done(&first);
    };
    let learnt = meanwhile(1, changed);
    assert_eq!(
        learnt.as_ref(),
        Some(&result),
        "it sees nothing of the change"
    );
    assert_eq!(meanwhile(2, changed), None, "it sees the change");
}

#[test]
fn nobody_waits_any_more_for_what_was_given_up() {
    let gave_up = meanwhile(1, |_, first| first.end(b"once", None));
    assert_eq!(gave_up, None);
    assert_eq!(meanwhile(1, |_, first| drop(first)), None, "with its call");
}

#[test]
fn whoever_would_hold_up_others_or_cannot_use_it_works_it_out_too() {
    let watches = Arc::default();
    let first = shelf(&watches, 2, None);
    begin(&first, b"once");
    // Another may wait for what this one works out.
    let second = shelf(&watches, 2, None);
    let earlier = shelf(&watches, 1, None);
    ended(&apart(move || {
        begin(&second, b"outer");
        begin(&second, b"once");
        begin(&earlier, b"once");
        // Those end without a word to whoever waits for the first.
        earlier.end(b"once", None);
        second.end(b"once", None);
    }));
    let name = Name::new(b"app".to_vec(), &b"once"[..]);
    let whose = || watches.whose(&name, (Version::ZERO, Deadline::ZERO));
    assert!(matches!(whose(), Whose::Another(_)));
    watches.lose();
    assert!(matches!(whose(), Whose::Own(_)), "of another state");
}

#[test]
fn a_call_waits_for_one_that_sees_no_more_than_it() {
    let watches: Arc<Watches> = Arc::default();
    let name = Name::new(b"app".to_vec(), &b"once"[..]);
    let seen = |version, millis| (Version::new(version), Deadline::from_millis(millis));
    let _working = watches.whose(&name, seen(2, 2));
    let Whose::Another(work) = watches.whose(&name, seen(2, 2)) else {
        panic!("another works it out");
    };
    let may = [(2, 2), (3, 3), (1, 2), (2, 1)].map(|(at, now)| work.may_serve(seen(at, now)));
    assert_eq!(may, [true, true, false, false]);
}
