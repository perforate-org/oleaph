//! Writing an app's data in the format that it writes now, some at a time.

use oleaph_codec::Reader;
use oleaph_data::{Format, unmarked};

use super::apps::{command, install, listing, prepare, shop, stamped, version};
use super::{apply, called, interpreting};
use crate::across::{Deadline, Moments, Primary, TxnId};
use crate::command::Command;
use crate::command::body::Digest;
use crate::command::body::Writing;
use crate::command::call::Call;
use crate::command::hand::{Hand, Passage};
use crate::command::install::{Curb, Debut, Install};
use crate::command::kept::modules;
use crate::command::script::graphing::Bare;
use crate::command::two_phase::{Contents, Decide, Decision, Handing, Prepare, Way};
use crate::command::txn::WriteBatch;
use crate::db::draft::Draft;
use crate::group;
use crate::outcome::{Abort, Outcome};
use crate::span::{End, SpaceId, Span, Spans};
use crate::state::{KvState, Memory, Sure as _};
use crate::version::Version;
use crate::{Candidate, Cohort, Editions, Snag};

/// A version whose map of the keys that begin with `n` changed once.
const NEW: &str = "formats map 6e 1 2\necho";

/// The format of the number `number`.
const fn format(number: u32) -> Format {
    Format::new(number)
}

fn committed(version: u64) -> Outcome {
    Outcome::Committed(Version::new(version))
}

/// A shard where the shop, of a version that knows of no change, keeps
/// `entries` by the version 2.
fn holding(entries: &[(&str, &[u8])]) -> KvState {
    interpreting();
    let mut state = KvState::default();
    let batch = entries
        .iter()
        .fold(WriteBatch::new(), |batch, (key, value)| {
            batch.put(format!("app/shop/{key}"), value.to_vec())
        });
    assert_eq!(command(&mut state, 1, Command::Kv(batch)), committed(1));
    assert_eq!(install(&mut state, 2, version("echo")), committed(2));
    let mark = state.latest().get(&group::setup_of("shop")).sure();
    assert_eq!(mark.as_deref(), Some(b"1".as_slice()));
    state
}

/// That the shop runs `body` and writes as `writing` says.
fn runs(body: &str, writing: Writing) -> Install {
    let digest = Digest::component(body.as_bytes());
    modules::keep(digest, body.as_bytes().into());
    listing(1, Editions::new(digest).writes(writing))
}

/// How the shop writes once it was switched to the format `number`, by the
/// record of the stamp `stamp`.
fn switched(number: u32, stamp: u64) -> Writing {
    stamped(stamp.saturating_sub(1)).switched(format(number))
}

fn step(state: &mut KvState, version: u64) -> Outcome {
    install(state, version, Install::Rewriting(shop()))
}

/// What `key` of the shop holds in `state`: its format, and the value.
fn value(state: &KvState, key: &str) -> (u32, String) {
    let kept = state.get(format!("app/shop/{key}").as_bytes()).unwrap();
    let kept = kept.unwrap();
    let (format, value) = unmarked(&kept).unwrap();
    (format.get(), String::from_utf8(value.to_vec()).unwrap())
}

/// How many keys, one after another, the shard has yet to look at, if any.
fn left(state: &KvState) -> Option<usize> {
    let mut all = state.rewritings();
    all.find(|(app, _)| **app == shop())
        .map(|(_, rewriting)| rewriting.left().iter().count())
}

/// Whether the shard has yet to look at the key `name` of the shop.
fn awaits(state: &KvState, name: &str) -> bool {
    let key = [shop().area().as_slice(), name.as_bytes()].concat();
    let rewriting = state.rewriting(&shop());
    rewriting.is_some_and(|rewriting| rewriting.left().contains(&key))
}

/// What stopped the shop, and why.
fn stopped(state: &KvState) -> Option<(Snag, Vec<u8>)> {
    let (_, rewriting) = state.rewritings().next()?;
    let stopped = rewriting.stopped()?;
    Some((stopped.at().clone(), stopped.reason().to_vec()))
}

/// Steps by the versions from `from` on until nothing is left, or it stops: how
/// many it took.
fn steps(state: &mut KvState, from: u64) -> usize {
    for (steps, version) in (from..).take(64).enumerate() {
        if left(state).is_none() || stopped(state).is_some() {
            return steps;
        }
        assert_eq!(step(state, version), committed(version));
    }
    panic!("it never ends");
}

/// Steps as `steps` does.
fn finish(state: &mut KvState, from: u64) {
    assert!(steps(state, from) < 64);
}

#[test]
fn an_app_rewrites_the_values_of_its_map_that_changed() {
    let mut state = holding(&[("m", b"other"), ("n1", b"a"), ("n2", b"b"), ("o", b"other")]);
    assert_eq!(left(&state), None);
    assert_eq!(
        install(&mut state, 3, runs(NEW, Writing::FIRST.stamped())),
        committed(3)
    );
    assert_eq!(left(&state), None, "it still writes the first");
    assert_eq!(
        install(&mut state, 4, runs(NEW, switched(2, 2))),
        committed(4)
    );
    assert_eq!(left(&state), Some(1));
    assert_eq!(value(&state, "n1"), (1, "a".to_owned()));

    assert_eq!(steps(&mut state, 5), 1);
    assert_eq!(value(&state, "n1"), (2, "a+".to_owned()));
    assert_eq!(value(&state, "n2"), (2, "b+".to_owned()));
    for key in ["m", "o"] {
        assert_eq!(value(&state, key), (1, "other".to_owned()), "of no map");
    }
    assert_eq!(step(&mut state, 9), committed(9), "nothing is left to do");
}

#[test]
fn an_app_goes_back_to_the_format_of_before() {
    let mut state = holding(&[("n1", b"a")]);
    assert_eq!(
        install(&mut state, 3, runs(NEW, switched(2, 1))),
        committed(3)
    );
    finish(&mut state, 4);
    assert_eq!(
        install(&mut state, 10, runs(NEW, switched(1, 2))),
        committed(10)
    );
    finish(&mut state, 11);
    assert_eq!(value(&state, "n1"), (1, "a+".to_owned()));
}

#[test]
fn many_values_take_more_than_one_command() {
    let names: Vec<String> = (0..100).map(|at| format!("n{at:03}")).collect();
    let entries: Vec<_> = names
        .iter()
        .map(|name| (name.as_str(), b"v".as_slice()))
        .collect();
    let mut state = holding(&entries);
    assert_eq!(
        install(&mut state, 3, runs(NEW, switched(2, 1))),
        committed(3)
    );
    assert_eq!(step(&mut state, 4), committed(4));
    let new = |held: &KvState| {
        let news = names.iter().filter(|name| value(held, name).0 == 2);
        news.count()
    };
    assert_eq!(new(&state), 16);
    assert_eq!(step(&mut state, 5), committed(5));
    assert_eq!(new(&state), 48, "more, as it burned little");

    // One that joins goes on where they are.
    let mut head = Vec::new();
    state.encode(&mut head).unwrap();
    let read = KvState::decode(&mut Reader::new(&head)).unwrap();
    assert_eq!(read, state);

    // A half of a split has what is left of its own.
    let mut far = state.split_off(b"app/shop/n070", Memory::default()).sure();
    assert_eq!(left(&far), Some(1));
    assert_eq!(
        [awaits(&state, "n069"), awaits(&state, "n070")],
        [true, false]
    );
    assert_eq!([awaits(&far, "n069"), awaits(&far, "n070")], [false, true]);
    finish(&mut state, 6);
    finish(&mut far, 6);
    assert!(names[..70].iter().all(|name| value(&state, name).0 == 2));
    assert!(names[70..].iter().all(|name| value(&far, name).0 == 2));
}

#[test]
fn large_values_are_given_a_few_at_a_time() {
    let large = vec![b'v'; 600 * 1024];
    let mut state = holding(&[("n1", &large), ("n2", &large), ("n3", &large)]);
    assert_eq!(
        install(&mut state, 3, runs(NEW, switched(2, 1))),
        committed(3)
    );
    assert_eq!(step(&mut state, 4), committed(4));
    let formats = ["n1", "n2", "n3"].map(|key| value(&state, key).0);
    assert_eq!(formats, [2, 2, 1]);
}

//= docs/apps.md#change-the-data-an-app-keeps
//# Install a version that handles the value, and it goes on.
#[test]
fn a_value_that_the_app_cannot_read_stops_it_until_another_version_runs() {
    let mut state = holding(&[("n1", b"a"), ("n2", b"bad"), ("n3", b"c")]);
    assert_eq!(
        install(&mut state, 3, runs(NEW, switched(2, 1))),
        committed(3)
    );
    finish(&mut state, 4);
    let key = b"app/shop/n2".to_vec();
    let why = b"not to be read".to_vec();
    assert_eq!(stopped(&state), Some((Snag::Value(key), why)));
    assert_eq!(
        value(&state, "n1"),
        (2, "a+".to_owned()),
        "those before are"
    );
    assert_eq!(value(&state, "n3"), (1, "c".to_owned()));
    assert_eq!(step(&mut state, 30), committed(30), "it stays as it is");
    assert!(stopped(&state).is_some());
    let answers = apply(
        &mut state,
        31,
        Call::app(shop(), b"p".to_vec(), Vec::new(), Vec::new()),
    );
    assert!(matches!(answers, Outcome::Called { .. }), "calls go on");

    let mut head = Vec::new();
    state.encode(&mut head).unwrap();
    assert_eq!(KvState::decode(&mut Reader::new(&head)).unwrap(), state);

    let same = switched(2, 1).stamped();
    assert_eq!(install(&mut state, 32, runs(NEW, same)), committed(32));
    assert!(stopped(&state).is_some(), "the same version");
    let fixed = format!("{NEW}\necho");
    assert_eq!(
        install(&mut state, 33, runs(&fixed, same.stamped())),
        committed(33)
    );
    assert_eq!(stopped(&state), None);
}

#[test]
fn a_value_that_the_app_leaves_as_it_is_stops_it() {
    let mut state = holding(&[("n1", b"stuck")]);
    assert_eq!(
        install(&mut state, 3, runs(NEW, switched(2, 1))),
        committed(3)
    );
    assert_eq!(step(&mut state, 4), committed(4));
    let (snag, why) = stopped(&state).unwrap();
    assert_eq!(snag, Snag::Value(b"app/shop/n1".to_vec()));
    let why = String::from_utf8(why).unwrap();
    assert_eq!(why, "the app left it in another format than 2");
}

#[test]
fn what_a_change_does_once_comes_before_the_values() {
    let does = "formats map 6e 1 2 4\nformats once 3\nonce 3 set at 3\nget at";
    let mut state = holding(&[("n1", b"a")]);
    assert_eq!(
        install(&mut state, 3, runs(does, switched(2, 1))),
        committed(3)
    );
    finish(&mut state, 4);
    let call = || Call::app(shop(), b"p".to_vec(), Vec::new(), Vec::new());
    assert_eq!(apply(&mut state, 8, call()), called(4, ""), "not yet");

    assert_eq!(
        install(&mut state, 10, runs(does, switched(4, 2))),
        committed(10)
    );
    assert_eq!(step(&mut state, 11), committed(11));
    assert_eq!(apply(&mut state, 12, call()), called(11, "3"));
    assert_eq!(value(&state, "n1").0, 2, "the values come after");
    let mark = state.latest().get(&group::setup_of("shop")).sure();
    assert_eq!(mark.as_deref(), Some(b"3".as_slice()));
    finish(&mut state, 13);
    assert_eq!(value(&state, "n1"), (4, "a+++".to_owned()));
}

#[test]
fn a_change_that_fails_stops_the_app_there() {
    let does = "formats once 2\nonce 2 nonsense";
    let mut state = holding(&[("n1", b"a")]);
    assert_eq!(
        install(&mut state, 3, runs(does, switched(2, 1))),
        committed(3)
    );
    assert_eq!(steps(&mut state, 4), 1);
    let failed = (Snag::Change(format(2)), b"failed".to_vec());
    assert_eq!(stopped(&state), Some(failed));
    let fixed = "formats once 2\nonce 2 set at 2\nget at";
    assert_eq!(
        install(&mut state, 5, runs(fixed, switched(2, 1).stamped())),
        committed(5)
    );
    finish(&mut state, 6);
    let call = Call::app(shop(), b"p".to_vec(), Vec::new(), Vec::new());
    assert_eq!(apply(&mut state, 9, call), called(7, "2"));
}

#[test]
fn what_stopped_an_app_is_told_in_words() {
    let value = Snag::Value(b"orders/\x07".to_vec());
    assert_eq!(value.to_string(), "at the value of `orders/\\x07`");
    let change = Snag::Change(format(3));
    assert_eq!(change.to_string(), "at the change to format 3");
}

//= docs/apps.md#change-the-data-an-app-keeps
//# runs once for the space, on the shard that holds the app's first key
#[test]
fn a_change_does_nothing_where_the_first_key_of_the_app_is_not() {
    let does = "formats once 2\nonce 2 set at 2";
    let mut state = holding(&[("n1", b"a")]);
    assert_eq!(
        install(&mut state, 3, runs(does, switched(2, 1))),
        committed(3)
    );
    let far = Span::new(b"app/shop/n".to_vec(), End::Unbounded).unwrap();
    let mut graph = Bare::new(Spans::from(far));
    let stamp = (Version::new(4), Deadline::ZERO);
    let step = Command::Install(Install::Rewriting(shop()));
    let applied = state.apply_beside(stamp, step, &mut graph, |_| {});
    assert_eq!(applied.sure(), committed(4));
    let mark = state.latest().get(&group::setup_of("shop")).sure();
    assert_eq!(mark.as_deref(), Some(b"1".as_slice()));
}

#[test]
fn an_app_that_starts_writes_the_newest_format() {
    interpreting();
    let mut state = KvState::default();
    let does = "formats map 6e 1 2\nformats once 3\nonce 3 nonsense\necho";
    assert_eq!(install(&mut state, 1, version(does)), committed(1));
    let written = |held: &KvState| {
        let (_, editions) = held.apps().next().unwrap();
        editions.writing().format()
    };
    assert_eq!(written(&state), format(3));
    finish(&mut state, 2);
    assert_eq!(stopped(&state), None, "a setup does all of it");

    // One that comes later changes nothing by itself.
    let next = "formats map 6e 1 2 4\nformats once 3\necho";
    assert_eq!(install(&mut state, 20, version(next)), committed(20));
    assert_eq!(written(&state), format(3));
}

#[test]
fn a_record_from_before_the_last_changes_nothing() {
    let mut state = holding(&[("n1", b"a")]);
    assert_eq!(
        install(&mut state, 3, runs(NEW, switched(2, 5))),
        committed(3)
    );
    assert_eq!(
        install(&mut state, 4, runs(NEW, switched(1, 4))),
        committed(4)
    );
    let (_, editions) = state.apps().next().unwrap();
    assert_eq!(editions.writing(), switched(2, 5));
}

#[test]
fn a_value_that_a_transaction_holds_waits_for_it() {
    let mut state = holding(&[("n0", b"a"), ("n1", b"b")]);
    let by = Some(Digest::component(NEW.as_bytes()));
    let put = || WriteBatch::new().put("app/shop/n1", "w");
    assert_eq!(
        install(&mut state, 3, runs(NEW, Writing::FIRST.stamped())),
        committed(3)
    );
    let prepared = prepare(&mut state, 4, put(), by);
    assert!(matches!(prepared, Outcome::Prepared { .. }), "{prepared:?}");
    assert_eq!(
        install(&mut state, 5, runs(NEW, switched(2, 2))),
        committed(5)
    );
    assert_eq!(step(&mut state, 6), committed(6));
    assert_eq!(value(&state, "n0").0, 2, "those before it do not wait");
    let locked = step(&mut state, 7);
    assert!(
        matches!(locked, Outcome::Aborted(Abort::Locked { .. })),
        "{locked:?}"
    );
    assert_eq!(stopped(&state), None);

    let primary = Primary::new(SpaceId::DEFAULT, "app/shop/n1");
    let commit = Decision::Commit(Moments::since(Deadline::ZERO));
    let decide = Decide::new(TxnId::new(4), primary, Deadline::from_millis(100), commit);
    let decided = command(&mut state, 8, Command::Decide(decide));
    assert!(matches!(decided, Outcome::Decided(_)), "{decided:?}");
    finish(&mut state, 9);
    assert_eq!(value(&state, "n1"), (2, "w+".to_owned()));

    let late = prepare(&mut state, 20, put(), by);
    assert_eq!(
        late,
        Outcome::Aborted(Abort::Reinstalled),
        "it writes the old"
    );
}

/// Hands the keys of the shop from `n<start>` to before `n<end>` over, `way`, by
/// three commands from `version` on.
fn hands(state: &mut KvState, version: u64, way: Way, (start, end): (char, char)) {
    let key = |at: char| format!("app/shop/n{at}").into_bytes();
    let span = Span::new(key(start), End::Before(key(end))).unwrap();
    let (id, expires) = (TxnId::new(version.into()), Deadline::from_millis(1_000));
    let primary = Primary::new(SpaceId::DEFAULT, "z");
    let passage = Passage::new(id, primary.clone(), expires, span.clone());
    let opened = match way {
        Way::Give => Hand::Still(passage),
        Way::Take => Hand::Open(passage),
    };
    assert_eq!(
        command(state, version, Command::Hand(opened)),
        committed(version)
    );
    let nothing = Draft::new(Version::ZERO).into_part(SpaceId::DEFAULT);
    let part = nothing.handing(Handing::new(way, span, Contents::new([0; 32])));
    let prepare = Prepare::alone(id, primary.clone(), expires, part).unwrap();
    let next = version.saturating_add(1);
    let prepared = command(state, next, Command::Prepare(prepare));
    assert!(matches!(prepared, Outcome::Prepared { .. }), "{prepared:?}");
    let decision = Decision::Committed(Deadline::from_millis(1));
    let decide = Decide::new(id, primary, expires, decision);
    let decided = command(state, next.saturating_add(1), Command::Decide(decide));
    assert!(matches!(decided, Outcome::Decided(_)), "{decided:?}");
}

#[test]
fn keys_that_go_to_another_shard_are_rewritten_there() {
    let values: &[(&str, &[u8])] = &[("n1", b"a"), ("n5", b"b"), ("n8", b"c")];
    let mut giver = holding(values);
    assert_eq!(
        install(&mut giver, 3, runs(NEW, switched(2, 2))),
        committed(3)
    );
    assert_eq!(left(&giver), Some(1));
    hands(&mut giver, 4, Way::Give, ('4', '6'));
    assert_eq!(left(&giver), Some(2), "what is before those, and after");

    // They may come in the format of before to a shard that is done.
    let mut taker = holding(&[]);
    assert_eq!(
        install(&mut taker, 3, runs(NEW, switched(2, 2))),
        committed(3)
    );
    finish(&mut taker, 4);
    assert_eq!(left(&taker), None);
    hands(&mut taker, 70, Way::Take, ('4', '6'));
    assert_eq!(left(&taker), Some(1));
    finish(&mut taker, 80);
    assert_eq!(left(&taker), None);

    let mut first = holding(&[]);
    hands(&mut first, 3, Way::Take, ('4', '6'));
    assert_eq!(left(&first), None, "of an app whose format never changed");
}

#[test]
fn an_app_that_is_full_rewrites_what_it_has() {
    let mut state = holding(&[("n1", b"a")]);
    assert_eq!(
        install(&mut state, 3, runs(NEW, switched(2, 1))),
        committed(3)
    );
    let full = Install::Curb {
        app: shop(),
        curb: Curb::Full,
    };
    assert_eq!(install(&mut state, 4, full), committed(4));
    finish(&mut state, 5);
    assert_eq!(value(&state, "n1").0, 2);
}

/// That the shop goes on to the newest format it knows with the version of
/// `body`.
fn with(body: &str) -> Install {
    let with = Digest::component(body.as_bytes());
    Install::Format { app: shop(), with }
}

fn writes(state: &KvState) -> u32 {
    let (_, editions) = state.apps().next().unwrap();
    editions.writing().format().get()
}

#[test]
fn a_controller_has_an_app_go_on_to_the_newest_format_and_back() {
    let mut state = holding(&[("n1", b"a")]);
    assert_eq!(
        install(&mut state, 3, with("other")),
        Outcome::Aborted(Abort::Uninstalled),
        "it keeps no such version"
    );
    assert_eq!(install(&mut state, 3, version(NEW)), committed(3));
    assert_eq!((writes(&state), left(&state)), (1, None), "not by itself");
    assert_eq!(install(&mut state, 4, with(NEW)), committed(4));
    assert_eq!((writes(&state), left(&state)), (2, Some(1)));
    let back = Install::Switch {
        app: shop(),
        digest: Digest::component(b"echo"),
    };
    let unreadable = Outcome::Aborted(Abort::Outdated(format(2)));
    assert_eq!(install(&mut state, 5, back.clone()), unreadable);
    finish(&mut state, 5);
    assert_eq!(value(&state, "n1"), (2, "a+".to_owned()));
    assert_eq!(install(&mut state, 10, back.clone()), unreadable);
    assert_eq!(install(&mut state, 10, with(NEW)), committed(10));
    assert_eq!(left(&state), None, "it writes that already");

    assert_eq!(install(&mut state, 11, with("echo")), committed(11));
    assert_eq!(writes(&state), 1);
    assert_eq!(
        install(&mut state, 12, back.clone()),
        Outcome::Aborted(Abort::Outdated(format(1))),
        "some is still in the second"
    );
    finish(&mut state, 12);
    assert_eq!(value(&state, "n1"), (1, "a+".to_owned()));
    assert_eq!(install(&mut state, 20, back), committed(20));
}

//= docs/apps.md#change-the-data-an-app-keeps
//# A version that cannot read all the data is refused
#[test]
fn a_version_that_lacks_a_format_kept_here_is_not_taken() {
    let mut state = holding(&[("n1", b"a")]);
    assert_eq!(install(&mut state, 3, version(NEW)), committed(3));
    let (later, only) = ("formats map 6e 2 3\necho", "formats map 6e 2\necho");
    let unreadable = |number| Outcome::Aborted(Abort::Outdated(format(number)));
    let trial = |body: &str| Install::Trial {
        app: shop(),
        body: body.as_bytes().to_vec(),
    };
    assert_eq!(install(&mut state, 4, version(later)), unreadable(1));
    assert_eq!(install(&mut state, 4, trial(only)), unreadable(1));
    assert_eq!(install(&mut state, 4, with(NEW)), committed(4));
    assert_eq!(
        install(&mut state, 5, version(later)),
        unreadable(2),
        "one is left in the first"
    );
    finish(&mut state, 5);
    assert_eq!(install(&mut state, 10, version(later)), committed(10));
    assert_eq!(writes(&state), 2);
}

#[test]
fn a_version_with_no_way_back_writes_its_format_at_once() {
    let mut state = holding(&[("n1", b"a")]);
    let only = "formats map 6e 1 2!\necho";
    let parting = Outcome::Aborted(Abort::Parting(format(1)));
    let before = writes(&state);
    assert_eq!(install(&mut state, 3, version(only)), parting);
    let leaving = |number| Install::Leaving {
        app: shop(),
        body: only.as_bytes().to_vec(),
        format: format(number),
    };
    assert_eq!(install(&mut state, 3, leaving(2)), parting, "not that one");
    assert_eq!(writes(&state), before);
    assert_eq!(install(&mut state, 3, leaving(1)), committed(3));
    assert_eq!((writes(&state), left(&state)), (2, Some(1)));
    finish(&mut state, 4);
    let none = Outcome::Aborted(Abort::Outdated(format(2)));
    assert_eq!(install(&mut state, 10, with("echo")), none);
}

/// Some people get a version for as long as each of the two reads what the
/// other writes.
#[test]
fn a_version_that_some_people_get_goes_with_the_other() {
    let mut state = holding(&[("n1", b"a")]);
    let (only, later) = ("formats map 6e 1 2!\necho", "formats map 6e 2 3\necho");
    let digest = |body: &str| {
        let digest = Digest::component(body.as_bytes());
        modules::keep(digest, body.as_bytes().into());
        digest
    };
    let fits = |body| state.fits_beside(&shop(), digest(body));
    assert_eq!(fits("echo"), Ok(()));
    assert_eq!(fits(NEW), Ok(()));
    assert_eq!(fits(only), Err(Abort::Parting(format(1))));
    assert_eq!(fits(later), Err(Abort::Outdated(format(1))));

    let mut changes = 0;
    let mut beside = |of: &mut KvState, candidate| {
        changes += 1;
        let mut editions = Editions::new(digest(NEW));
        editions.take(digest("echo"), Debut::Trial);
        let cohort = Cohort::new(changes, "5%".parse().unwrap());
        assert!(editions.begin(Candidate::new(digest(candidate), cohort)));
        let version = changes + 2;
        let listed = install(of, version, listing(changes, editions));
        assert_eq!(listed, committed(version));
    };
    let outdated = Outcome::Aborted(Abort::Outdated(format(1)));
    beside(&mut state, "echo");
    assert_eq!(install(&mut state, 9, with(NEW)), outdated, "it reads none");
    beside(&mut state, only);
    assert_eq!(install(&mut state, 9, with("echo")), outdated, "or writes");
    assert_eq!(install(&mut state, 9, with(NEW)), committed(9));
    assert_eq!(writes(&state), 2);
}

/// The interpreter keeps when a value goes away for these alone.
#[test]
fn a_rewriting_tells_which_values_it_was_given() {
    let key = |name: &[u8]| [shop().area().as_slice(), name].concat();
    let entry = |name: &[u8]| (name.to_vec(), b"old".to_vec());
    let rewriting = Call::rewriting(shop(), vec![entry(b"a"), entry(b"b")]);
    assert!(rewriting.is_to_rewrite(&key(b"a")) && rewriting.is_to_rewrite(&key(b"b")));
    assert!(!rewriting.is_to_rewrite(&key(b"old")));
    let change = Call::change(shop(), Format::FIRST);
    assert!(!change.is_to_rewrite(&key(b"a")));
}

#[test]
fn an_app_that_is_removed_has_nothing_left_to_rewrite() {
    let mut state = holding(&[("n1", b"a")]);
    let new = runs(NEW, switched(2, 2));
    assert_eq!(install(&mut state, 3, new), committed(3));
    assert!(awaits(&state, "n1"));
    let removed = install(&mut state, 4, Install::Removal(shop()));
    assert_eq!(removed, committed(4));
    assert_eq!(left(&state), None);
}
