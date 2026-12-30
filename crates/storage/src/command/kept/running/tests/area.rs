//! Apps of areas of a shard: each knows its own keys and name, and nothing of
//! the others.

use oleaph_data::Format;

use super::apps::{command, install, shop, version};
use super::{called, digest, interpreting};
use crate::across::Deadline;
use crate::command::Command;
use crate::command::body::{Access, Digest};
use crate::command::call::Call;
use crate::command::install::{Debut, Fuel, Install};
use crate::command::kept::area::Installed;
use crate::command::kept::area::timers::Timer;
use crate::command::outcall::caller::Caller;
use crate::command::outcall::message::{Delivery, MessageId};
use crate::command::script::{Script, When};
use crate::command::txn::WriteBatch;
use crate::group;
use crate::outcome::{Abort, Outcome};
use crate::span::Prefix;
use crate::state::KvState;
use crate::version::Version;

/// Two areas side by side.
fn areas() -> [Prefix; 2] {
    ["a/", "b/"].map(Prefix::new)
}

/// What has a shard do `install` in `area`.
fn within(area: &Prefix, install: Install) -> Install {
    let Some(Command::Install(install)) = Command::Install(install).under(area) else {
        panic!("a change to the apps of an area");
    };
    install
}

/// A call of the app `shop` of `area`, on all of its keys.
fn of(area: &Prefix) -> Call {
    let call = Call::app(shop(), b"p".to_vec(), Vec::new(), Vec::new());
    let Some(Command::Call(call)) = Command::Call(call).under(area) else {
        panic!("a call of an app of an area");
    };
    call
}

fn ask(state: &mut KvState, version: u64, call: Call) -> Outcome {
    command(state, version, Command::Call(call))
}

/// A shard with `body` as `shop` in the first area.
fn having(body: &str) -> KvState {
    interpreting();
    let mut state = KvState::default();
    let [area, _] = areas();
    let installed = install(&mut state, 1, within(&area, version(body)));
    assert_eq!(installed, Outcome::Committed(Version::new(1)));
    state
}

#[test]
fn an_area_has_apps_of_its_own() {
    let mut state = having("set n one\nall");
    let [one, other] = areas();
    assert_eq!(ask(&mut state, 2, of(&one)), called(2, "one"));
    assert_eq!(
        ask(&mut state, 3, of(&other)),
        Outcome::Aborted(Abort::Uninstalled),
        "the other has none"
    );
    let own = Call::app(shop(), b"p".to_vec(), Vec::new(), Vec::new());
    assert_eq!(
        ask(&mut state, 3, own),
        Outcome::Aborted(Abort::Uninstalled),
        "nor has the shard"
    );
    let _installed = install(&mut state, 4, within(&other, version("set n two\nall")));
    assert_eq!(ask(&mut state, 5, of(&other)), called(5, "two"));
    let key = one.key(&[b"app/shop/".as_slice(), &group::key(b"n", b"")].concat());
    assert_eq!(state.get(&key).unwrap().as_deref(), Some(b"one".as_slice()));
    assert_eq!(state.apps().count(), 0, "the shard's record has neither");
    let versions = state.installed(&other).unwrap();
    assert_eq!(
        versions.versions().collect::<Vec<_>>(),
        [Digest::component(b"set n two\nall")]
    );
}

#[test]
fn what_an_area_keeps_of_its_apps_lies_among_its_keys() {
    let state = having("setup set n first\nget n");
    let [area, _] = areas();
    let keys: Vec<_> = state.keys().map(Result::unwrap).collect();
    let n = [b"app/shop/".as_slice(), &group::key(b"n", b"")].concat();
    let expected = [b"app.".to_vec(), group::setup_of("shop"), n].map(|key| area.key(&key));
    assert_eq!(
        keys, expected,
        "the record, the setup's mark and what it wrote"
    );
    assert_eq!(Installed::key(&area), b"a/app.");
    assert_eq!(Installed::made_of(&area), b"a/app.parts");
}

#[test]
fn an_area_s_settings_are_its_own() {
    let mut state = having("given");
    let [area, other] = areas();
    let fuel = Fuel::new(1234);
    let _set = install(&mut state, 2, within(&area, Install::Fuel(fuel)));
    let fuel_in = |state_at: &KvState, place| {
        let apps = state_at.installed(place).unwrap();
        apps.allowance().fuel()
    };
    assert_eq!(fuel_in(&state, &area), fuel);
    assert_eq!(fuel_in(&state, &other), Installed::FUEL);
    assert_eq!(ask(&mut state, 3, of(&area)), called(2, "1234 ByShard"));
}

#[test]
fn an_app_of_an_area_is_paused_there_alone() {
    let mut state = having("given");
    let [area, other] = areas();
    let _too = install(&mut state, 2, within(&other, version("given")));
    let pausing = format!("paused:/*@{}", u64::MAX);
    let pause = Install::Pause {
        app: shop(),
        pausing: pausing.parse().unwrap(),
    };
    let _paused = install(&mut state, 3, within(&area, pause));
    let pauses_in = |place| state.installed(place).unwrap().pauses_of(&shop());
    assert_eq!(pauses_in(&area).at(Deadline::ZERO).count(), 1);
    assert_eq!(pauses_in(&other).at(Deadline::ZERO).count(), 0);
    let asked = [&area, &other].map(|place| ask(&mut state, 4, of(place)));
    assert!(
        matches!(
            asked,
            [Outcome::Aborted(Abort::Paused(_)), Outcome::Called { .. }]
        ),
        "{asked:?}"
    );
}

//= docs/shared-shards.md#run-apps
//# An app reads and writes the keys of its own space only.
#[test]
fn an_app_of_an_area_reaches_no_key_outside_its_own() {
    let [area, _] = areas();
    for reaching in ["read b/x", "read a/x", "put a/x v", "put b/app/shop/x v"] {
        let mut state = having(reaching);
        let ended = ask(&mut state, 2, of(&area));
        assert!(
            matches!(ended, Outcome::Aborted(Abort::Undeclared(_))),
            "{reaching}: {ended:?}"
        );
    }
    let mut state = having("get n");
    let sharing = Call::app(shop(), b"p".to_vec(), Vec::new(), Vec::new());
    let sharing = sharing.with_shared(vec![b"x".to_vec()]).within(area);
    assert_eq!(sharing.shared(), [b"a/x".to_vec()], "the area's");
    assert_eq!(
        ask(&mut state, 2, sharing),
        Outcome::Aborted(Abort::Ungranted)
    );
}

#[test]
fn an_app_of_an_area_asks_for_nothing_the_shard_would_keep() {
    let [area, _] = areas();
    for asking in ["tell x", "say hello"] {
        let mut state = having(asking);
        assert_eq!(
            ask(&mut state, 2, of(&area)),
            Outcome::Aborted(Abort::Unanswerable),
            "{asking}"
        );
    }
}

#[test]
fn an_app_of_an_area_takes_a_message_once_wherever_the_area_goes() {
    let mut state = having("set n one\nall");
    let [area, other] = areas();
    let delivery = |id| Delivery::new(MessageId::new([id; 20]), Deadline::from_millis(9));
    let message = |to: &Prefix| of(to).delivering(delivery(1));
    assert_eq!(ask(&mut state, 2, message(&area)), called(2, "one"));
    let two = || version("set n two\nall");
    let _installed = install(&mut state, 3, within(&area, two()));
    assert_eq!(ask(&mut state, 4, message(&area)), called(3, "one"));
    let n = area.key(&[b"app/shop/".as_slice(), &group::key(b"n", b"")].concat());
    let held = |shard: &KvState| shard.get(&n).unwrap().map(std::borrow::Cow::into_owned);
    assert_eq!(held(&state), Some(b"one".to_vec()), "it did not run again");
    let _there = install(&mut state, 5, within(&other, two()));
    assert_eq!(ask(&mut state, 6, message(&other)), called(6, "two"));

    // The keys of the area are all that another shard needs.
    let keys: Vec<_> = state.keys().map(Result::unwrap).collect();
    let batch = keys.iter().fold(WriteBatch::new(), |batch, key| {
        batch.put(key.clone(), state.get(key).unwrap().unwrap())
    });
    let mut moved = KvState::default();
    let _put = command(&mut moved, 1, Command::Kv(batch));
    assert_eq!(ask(&mut moved, 2, message(&area)), called(1, "one"));
    let another = of(&area).delivering(delivery(2));
    assert_eq!(ask(&mut moved, 3, another), called(3, "two"));
}

#[test]
fn no_writer_of_an_area_says_which_messages_it_took() {
    let mut state = having("get n");
    let [area, _] = areas();
    let delivery = Delivery::new(MessageId::new([1; 20]), Deadline::from_millis(9));
    let _ran = ask(&mut state, 2, of(&area).delivering(delivery));
    let taken = area.key(&[b"app.took/".as_slice(), &[1; 20]].concat());
    assert!(state.get(&taken).unwrap().is_some());
    let forget = Command::Kv(WriteBatch::new().delete(taken));
    assert_eq!(state.lets(&area, &forget), Ok(false));
    let near = Command::Kv(WriteBatch::new().delete(area.key(b"app.took")));
    assert_eq!(state.lets(&area, &near), Ok(true), "another key");
}

#[test]
fn an_app_of_an_area_goes_and_so_do_its_keys() {
    let mut state = having("set n one\nall");
    let [area, _] = areas();
    let _ran = ask(&mut state, 2, of(&area));
    let _erased = install(&mut state, 3, within(&area, Install::Erasure(shop())));
    assert_eq!(state.installed(&area).unwrap().apps().count(), 0);
    assert_eq!(state.len().unwrap(), 1, "but the record");
    assert!(state.get(&Installed::key(&area)).unwrap().is_some());
    assert_eq!(
        ask(&mut state, 4, of(&area)),
        Outcome::Aborted(Abort::Uninstalled)
    );
}

#[test]
fn an_install_in_an_area_that_fails_changes_nothing() {
    let mut state = having("get n");
    let [area, _] = areas();
    let before = state.installed(&area).unwrap();
    let switch = Install::Switch {
        app: "other".parse().unwrap(),
        digest: digest(1),
    };
    assert_eq!(
        install(&mut state, 2, within(&area, switch)),
        Outcome::Aborted(Abort::Uninstalled)
    );
    let other = Install::App {
        app: "other".parse().unwrap(),
        body: b"setup nonsense".to_vec(),
    };
    assert!(matches!(
        install(&mut state, 3, within(&area, other)),
        Outcome::Aborted(Abort::Unstarted(_))
    ));
    assert_eq!(state.installed(&area).unwrap(), before);
}

#[test]
fn an_area_tells_what_only_its_apps_write() {
    let state = having("get n");
    let [area, other] = areas();
    let apps = state.installed(&area).unwrap();
    let lets = |key: Vec<u8>| {
        let batch = WriteBatch::new().put("a/x", "v").put(key, "v");
        state.lets(&area, &Command::Kv(batch)).unwrap()
    };
    for kept in ["app.", "app.parts", "app/shop.", "app/other.", "app/shop/x"] {
        assert!(apps.keeps(&area.key(kept.as_bytes())), "{kept}");
        assert!(!lets(area.key(kept.as_bytes())), "{kept}");
    }
    for free in ["app", "app/other/x", "x"] {
        assert!(!apps.keeps(&area.key(free.as_bytes())), "{free}");
        assert!(lets(area.key(free.as_bytes())), "{free}");
    }
    let kept = area.key(b"app/shop/x");
    let scripts = [
        (Script::new().get(kept.clone()), true),
        (Script::new().put(kept.clone(), "v", When::Always), false),
        (Script::new().get(kept.clone()).take(kept), false),
    ];
    for (script, is_let) in scripts {
        let command = Command::Script(script);
        assert_eq!(state.lets(&area, &command), Ok(is_let), "{command:?}");
    }
    assert!(!apps.keeps(&other.key(b"app.")), "another's");
    assert!(
        !Installed::read(&area, None).keeps(&area.key(b"app/shop/x")),
        "of an app that is not installed"
    );
    assert_eq!(
        Installed::read(&area, Some(b"garbled")),
        Installed::read(&area, None)
    );
}

#[test]
fn a_call_and_a_change_of_an_area_round_trip() {
    let [area, _] = areas();
    let calls = [
        Command::Call(of(&area).with_access(Access::Read)),
        Command::Install(within(&area, version("echo"))),
        Command::Install(within(&area, Install::Removal(shop()))),
    ];
    for command in calls {
        let encoded = command.clone().encode().unwrap();
        assert_eq!(Command::decode(encoded.payload()).unwrap(), command);
        assert_eq!(command.place(), Some(&area));
        assert_eq!(command.under(&area), None, "an area holds no other");
    }
    assert_eq!(of(&area).home(), b"a/app/shop/");
    assert_eq!(of(&area).place(), Some(&area));
    let by_digest = Call::new(digest(1), Vec::new(), Vec::new());
    assert_eq!(Command::Call(by_digest.clone()).under(&area), None);
    assert_eq!(by_digest.clone().within(area), by_digest);
}

#[test]
fn an_app_of_an_area_keeps_the_format_of_its_data() {
    let old = "formats map 6e 1 2\nset n x";
    let mut state = having("set n x");
    let [area, _] = areas();
    let written = |kept_by: &KvState| {
        let kept = kept_by.installed(&area).unwrap();
        let (_, editions) = kept.apps().next().unwrap();
        (editions.live(), editions.writing().format())
    };
    let installed = install(&mut state, 2, within(&area, version(old)));
    assert_eq!(installed, Outcome::Committed(Version::new(2)));
    let next = Digest::component(old.as_bytes());
    assert_eq!(written(&state), (next, Format::FIRST));
    let with = |digest| {
        let app = shop();
        within(&area, Install::Format { app, with: digest })
    };
    let told = install(&mut state, 3, with(next));
    assert_eq!(told, Outcome::Committed(Version::new(3)));
    assert_eq!(written(&state), (next, Format::FIRST), "it stays");
    // One that cannot write that any more does not come, even if that is meant.
    let anew = "formats map 6e 1 2!\nset n x";
    let leaving = Install::of((shop(), anew.into()), Debut::Leaving(Format::FIRST));
    for (at, one) in (4..).zip([version(anew), leaving]) {
        let refused = install(&mut state, at, within(&area, one));
        assert_eq!(refused, Outcome::Aborted(Abort::Outdated(Format::FIRST)));
    }
    assert_eq!(written(&state), (next, Format::FIRST));
}

#[test]
fn a_change_of_an_area_within_another_does_not_decode() {
    let [area, _] = areas();
    let once = within(&area, Install::Removal(shop()));
    let twice = Install::Within {
        area,
        install: Box::new(once),
    };
    let encoded = Command::Install(twice).encode().unwrap();
    assert!(Command::decode(encoded.payload()).is_err());
}

#[test]
fn a_timer_of_an_area_is_a_key_of_it_until_it_fires() {
    let mut state = having("later");
    let [area, other] = areas();
    assert_eq!(ask(&mut state, 2, of(&area)), called(2, ""));
    let [timer] = &state.timers(&area, 9).unwrap()[..] else {
        panic!("one timer");
    };
    assert_eq!(timer.due(), Deadline::ZERO);
    let key = [b"a/app.timers/".as_slice(), &[0; 15], &[2], &[0; 4]].concat();
    assert_eq!(timer.key(), key);
    assert!(Timer::is_under(area.strip(&key).unwrap()));
    assert!(!Timer::is_under(b"app.took/x") && !Timer::is_under(b"n"));
    let value = state.get(&key).unwrap().unwrap().into_owned();
    assert_eq!(timer.length(), value.len());
    assert_eq!(state.outbox().count(), 0, "the shard keeps none itself");
    assert_eq!(state.timers(&other, 9), Ok(Vec::new()));

    let call = timer.clone().into_call().unwrap();
    assert_eq!(call.place(), Some(&area));
    assert_eq!(call.app_name(), Some(&shop()));
    assert_eq!(call.procedure_name(), Some(b"rang".as_slice()));
    assert_eq!((call.caller(), call.cause()), (Caller::Shard, None));

    let gone = Command::Kv(WriteBatch::new().delete(key.clone()));
    assert_eq!(
        state.lets(&area, &gone),
        Ok(false),
        "no writer takes it off"
    );
    let garbled = WriteBatch::new()
        .put(key, "garbled")
        .put("a/app.timers/x", "");
    let _put = command(&mut state, 3, Command::Kv(garbled));
    let timers = state.timers(&area, 9).unwrap();
    let calls: Vec<_> = timers.into_iter().map(Timer::into_call).collect();
    assert_eq!(calls, [None], "nothing to call, and what is no timer");
}

#[test]
fn a_timer_takes_no_place_of_one_that_came_from_another_shard() {
    let mut state = having("later");
    let [area, _] = areas();
    let place = |version: u8, index: u8| {
        let id = [&[0; 15][..], &[version], &[0; 3], &[index]].concat();
        [b"a/app.timers/".as_slice(), &id].concat()
    };
    let batch = WriteBatch::new()
        .put(place(3, 0), "x")
        .put(place(3, 1), "y");
    let _put = command(&mut state, 2, Command::Kv(batch));
    let _set = ask(&mut state, 3, of(&area));
    let timers = state.timers(&area, 9).unwrap();
    let keys: Vec<_> = timers.iter().map(Timer::key).collect();
    assert_eq!(keys, [place(3, 0), place(3, 1), place(3, 2)]);
    assert_eq!(state.timers(&area, 2).unwrap().len(), 2, "as many as asked");
}
