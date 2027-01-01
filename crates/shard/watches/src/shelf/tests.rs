use std::ops::Bound;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread;
use std::time::Duration;

use oleaph_storage::{Deadline, Recalled, Version, Witness as _, Working as _};
use proptest::collection::vec;
use proptest::prelude::*;

use super::Shelf;
use super::layers::{Layers, MOST_OTHERS};
use crate::reads::Recorder;
use crate::results::underway::Whose;
use crate::room::Name;
use crate::tests::labels;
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
    assert_eq!(shelf.recall(question), Recalled::Begun);
}

/// `result`, as it is found.
fn kept(result: &[u8]) -> Recalled {
    Recalled::Kept(result.into())
}

/// `question`, as what has to be asked first.
fn first(question: &[u8]) -> Recalled {
    Recalled::First(question.into())
}

/// Ends the work on `question`, which came to `result`.
fn end(shelf: &Shelf, question: &[u8], result: &[u8]) {
    shelf.end(question, Some((result.into(), 1)));
}

/// Whether `shelf` finds `question` at once. It gives up the work on one that is
/// not there.
fn finds(shelf: &Shelf, question: &[u8]) -> bool {
    match shelf.recall(question) {
        Recalled::Kept(_) => true,
        Recalled::Begun => {
            shelf.end(question, None);
            false
        }
        Recalled::First(_) => false,
        Recalled::Nowhere | _ => panic!("a shelf keeps results"),
    }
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
    assert_eq!(another.recall(b"inner"), kept(b"i"));
    another.end(b"another", Some((b"n"[..].into(), 1)));
    let is_there = |version| finds(&shelf(&watches, version, None), b"another");
    assert!(is_there(8));
    assert!(!is_there(10), "a value of the inner one is gone");
    write(&watches, 2, b"b");
    assert!(!is_there(2));
}

/// Has `version` change `b`, which `inner` reads, and a call that sees it ask
/// for `outer`, for which it makes `inner` come to `result` first: what it learns
/// then, and the call.
fn again(watches: &Arc<Watches>, version: u64, result: &[u8]) -> (Recalled, Shelf) {
    write(watches, version, b"b");
    let call = shelf(watches, version, None);
    assert_eq!(call.recall(b"outer"), first(b"inner"));
    begin(&call, b"inner");
    call.key(b"b");
    end(&call, b"inner", result);
    (call.recall(b"outer"), call)
}

#[test]
fn a_result_stands_while_those_within_it_come_to_the_same() {
    let watches = Arc::default();
    work(&shelf(&watches, 1, None));
    for version in [2, 3] {
        assert_eq!(again(&watches, version, b"i").0, kept(b"o"));
        assert_eq!(found(&watches, version), [true, true]);
    }
    let (learnt, call) = again(&watches, 4, b"another");
    assert_eq!(learnt, Recalled::Begun);
    assert_eq!(call.recall(b"inner"), kept(b"another"));
    end(&call, b"outer", b"p");
    write(&watches, 5, b"d");
    assert_eq!(found(&watches, 5), [true, true], "nothing but the other");
    let (formerly, _) = again(&watches, 6, b"i");
    assert_eq!(formerly, Recalled::Begun, "as it was before the last");
}

#[test]
fn a_result_goes_when_one_within_it_cannot_be_had() {
    let watches = Arc::default();
    work(&shelf(&watches, 1, None));
    write(&watches, 2, b"b");
    let call = shelf(&watches, 2, None);
    assert_eq!(call.recall(b"outer"), first(b"inner"));
    begin(&call, b"inner");
    call.end(b"inner", None);
    assert_eq!(call.recall(b"outer"), Recalled::Begun, "asked for once");
}

#[test]
fn what_is_asked_for_to_look_at_a_result_is_no_part_of_another() {
    let watches = Arc::default();
    work(&shelf(&watches, 1, None));
    write(&watches, 2, b"b");
    let whole = Arc::new(Recorder::default());
    let call = shelf(&watches, 2, Some(&whole));
    begin(&call, b"outermost");
    assert_eq!(call.recall(b"outer"), first(b"inner"));
    begin(&call, b"inner");
    call.key(b"f");
    end(&call, b"inner", b"another");
    assert_eq!(call.recall(b"outer"), Recalled::Begun);
    call.key(b"g");
    end(&call, b"outer", b"o");
    end(&call, b"outermost", b"m");
    let reads = whole.recorded().reads;
    let has = |key: &[u8]| reads.looked_keys().looks_at(&key.into());
    assert_eq!([b"b", b"f", b"g"].map(|key| has(key)), [false, false, true]);
    write(&watches, 3, b"f");
    let after = shelf(&watches, 3, None);
    assert!(finds(&after, b"outermost"), "it was made without that");
}

#[test]
fn a_result_of_many_others_goes_with_what_was_read_for_any() {
    let watches = Arc::default();
    let call = shelf(&watches, 1, None);
    let others = |count: usize| (0..count).map(|at| format!("{at}").into_bytes());
    for (name, count) in [(b"few", MOST_OTHERS), (b"all", MOST_OTHERS + 1)] {
        begin(&call, name);
        for other in others(count).chain(others(count)) {
            if call.recall(&other) == Recalled::Begun {
                call.key(&other);
                end(&call, &other, b"same");
            }
        }
        end(&call, name, b"r");
    }
    let learn = |version, name| shelf(&watches, version, None).recall(name);
    assert_eq!(learn(1, b"few"), kept(b"r"));
    assert_eq!(learn(1, b"all"), kept(b"r"));
    write(&watches, 2, b"1");
    assert_eq!(learn(2, b"few"), first(b"1"));
    assert_eq!(learn(2, b"all"), Recalled::Begun);
}

#[test]
fn those_who_look_at_one_result_have_the_other_worked_out_once() {
    let watches = Arc::default();
    work(&shelf(&watches, 1, None));
    write(&watches, 2, b"b");
    let calls = [(); 2].map(|()| shelf(&watches, 2, None));
    for call in &calls {
        assert_eq!(call.recall(b"outer"), first(b"inner"));
    }
    let [one, another] = calls;
    begin(&one, b"inner");
    let asking = apart(move || (another.recall(b"inner"), another.recall(b"outer")));
    is_waited_for(&watches, b"inner", &asking);
    one.key(b"b");
    end(&one, b"inner", b"i");
    assert_eq!(ended(&asking), (kept(b"i"), kept(b"o")));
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
    let find = |shelf: &Shelf| assert_eq!(shelf.recall(b"outer"), kept(b"o"));
    let found = [b"a", b"b", b"d"].to_vec();
    assert_eq!(recorded(&find), (found, until), "as it is found");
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
fn meanwhile(version: u64, end: impl FnOnce(&Arc<Watches>, Shelf)) -> Recalled {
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
        learnt != Recalled::Begun,
        "it is told what that is made of"
    );
    learnt
}

#[test]
fn whoever_asks_for_what_is_worked_out_waits_for_it() {
    let done = |shelf: &Shelf| end(shelf, b"once", b"r");
    for version in [1, 2] {
        let learnt = meanwhile(version, |_, first| done(&first));
        assert_eq!(learnt, kept(b"r"), "{version}");
    }
    let changed = |watches: &Arc<Watches>, first: Shelf| {
        write(watches, 2, b"a");
        done(&first);
    };
    let learnt = meanwhile(1, changed);
    assert_eq!(learnt, kept(b"r"), "it sees nothing of the change");
    let later = meanwhile(2, changed);
    assert_eq!(later, Recalled::Begun, "it sees the change");
}

#[test]
fn whoever_waited_is_told_what_the_others_were_made_of_too() {
    let watches = Arc::default();
    let first = shelf(&watches, 1, None);
    begin(&first, b"outer");
    begin(&first, b"inner");
    first.key(b"b");
    end(&first, b"inner", b"i");
    let whole = Arc::new(Recorder::default());
    let second = shelf(&watches, 1, Some(&whole));
    let asking = apart(move || second.recall(b"outer"));
    is_waited_for(&watches, b"outer", &asking);
    end(&first, b"outer", b"o");
    assert_eq!(ended(&asking), kept(b"o"));
    let reads = whole.recorded().reads;
    assert!(reads.looked_keys().looks_at(&b"b".to_vec().into()));
}

#[test]
fn what_is_read_is_noted_only_for_someone() {
    let nobody = Layers::new(None);
    assert!(!nobody.is_noting());
    nobody.begin();
    assert!(nobody.is_noting(), "for the result that is worked out");
    nobody.check(Name::new(b"app".to_vec(), &b"once"[..]), Vec::new());
    assert!(!nobody.is_noting(), "nothing is made of a check");
    let somebody = Layers::new(Some(Arc::default()));
    assert!(somebody.is_noting());
}

#[test]
fn nobody_waits_any_more_for_what_was_given_up() {
    let gave_up = meanwhile(1, |_, first| first.end(b"once", None));
    assert_eq!(gave_up, Recalled::Begun);
    let gone = meanwhile(1, |_, first| drop(first));
    assert_eq!(gone, Recalled::Begun, "with its call");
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

/// The values of the keys `a`, `b` and `c`.
type Values = [u8; 3];

/// What the function `what` comes to, which reads those by `read` and asks for
/// the functions before it by `ask`.
fn function(what: u8, read: impl Fn(u8) -> u8, ask: impl Fn(u8) -> u8) -> u8 {
    match what {
        0 => read(b'a').div_euclid(2),
        1 if read(b'b') > 1 => ask(0).saturating_add(1),
        1 => 0,
        _ if ask(1) > 0 => ask(0).saturating_add(read(b'c').div_euclid(2)),
        _ => read(b'c'),
    }
}

fn value([a, b, c]: Values, key: u8) -> u8 {
    match key {
        b'a' => a,
        b'b' => b,
        _ => c,
    }
}

/// What it comes to on `values`.
fn truth(what: u8, values: Values) -> u8 {
    let ask: &dyn Fn(u8) -> u8 = &|other| truth(other, values);
    function(what, |key| value(values, key), ask)
}

/// What a call learns that asks `shelf` for the function `what`, and sees
/// `values`.
fn learn(shelf: &Shelf, what: u8, values: Values) -> u8 {
    loop {
        match shelf.recall(&[what]) {
            Recalled::Kept(result) => return result.first().copied().unwrap(),
            Recalled::First(other) => {
                let other = other.first().copied().unwrap();
                let _learnt = learn(shelf, other, values);
            }
            Recalled::Begun | Recalled::Nowhere | _ => break,
        }
    }
    let read = |key| {
        shelf.key(&[key]);
        value(values, key)
    };
    let ask: &dyn Fn(u8) -> u8 = &|other| learn(shelf, other, values);
    let result = function(what, read, ask);
    end(shelf, &[what], &[result]);
    result
}

proptest! {
    /// Whatever changes between the calls, and whichever version each sees, it
    /// learns what the function would come to on that.
    #[test]
    fn a_call_learns_what_the_function_would_come_to(
        steps in vec((0..3_usize, 0..5_u8, 0..3_u8, 0..3_usize), 1..40),
    ) {
        let watches = Arc::default();
        // By version, the newest last.
        let mut past: Vec<(u64, Values)> = vec![(1, [0; 3])];
        for (key, new, what, ago) in steps {
            let (newest, mut next) = past.last().copied().unwrap();
            if new < 4 {
                next[key] = new;
                let version = newest.saturating_add(1);
                write(&watches, version, [b"a", b"b", b"c"][key]);
                past.push((version, next));
            }
            let seen = past.iter().rev().nth(ago).or_else(|| past.first());
            let (version, values) = seen.copied().unwrap();
            let call = shelf(&watches, version, None);
            prop_assert_eq!(learn(&call, what, values), truth(what, values));
            prop_assert!(call.working.lock().is_empty(), "all work ended");
        }
    }
}
