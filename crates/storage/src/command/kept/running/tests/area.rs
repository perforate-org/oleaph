//! Apps of areas of a shard: each knows its own keys and name, and nothing of
//! the others.

use std::time::Duration;

use oleaph_data::{Format, unmarked};
use oleaph_levels::Level;

use super::apps::{command, install, prepare, shop, version};
use super::{called, digest, interpreting};
use crate::across::{Deadline, Primary, TxnId};
use crate::command::Command;
use crate::command::body::{Access, Digest};
use crate::command::call::Call;
use crate::command::call::Caller;
use crate::command::install::{DaemonName, Debut, Fuel, Install};
use crate::command::kept::area::Installed;
use crate::command::kept::area::requests::Inquiry;
use crate::command::kept::area::timers::Timer;
use crate::command::kept::modules;
use crate::command::kept::rewriting::Snag;
use crate::command::outcall::daemon::{DaemonCall, DaemonTurn};
use crate::command::outcall::message::{Delivery, MessageId};
use crate::command::outcall::{
    Outcall, OutcallId, Outcalled, Recipient, Response, Sent, Unanswered,
};
use crate::command::script::asked::{Published, Said};
use crate::command::script::{Script, When};
use crate::command::two_phase::{Decide, Decision};
use crate::command::txn::WriteBatch;
use crate::db::draft::{Draft, Finished};
use crate::group;
use crate::outcome::{Abort, Interpreted, Outcome};
use crate::span::{Prefix, SpaceId};
use crate::state::{KvState, Noted, fits_in_area};
use crate::telling::Telling;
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

/// The procedure of `command`, a call of the shard's of the app of the first
/// area, and its arguments.
fn handing(command: &Command) -> (Vec<u8>, Vec<Vec<u8>>) {
    let Command::Call(call) = command else {
        panic!("a call");
    };
    let [area, _] = areas();
    let of = (call.place(), call.app_name(), call.caller(), call.cause());
    assert_eq!(of, (Some(&area), Some(&shop()), Caller::Shard, None));
    let procedure = call.procedure_name().unwrap();
    (procedure.to_vec(), call.args().to_vec())
}

#[test]
fn a_request_of_an_area_is_a_key_of_it_until_it_is_answered() {
    let mut state = having("fetch x");
    let [area, other] = areas();
    let now = Deadline::from_millis(5);
    let asked = Command::Call(of(&area));
    let _asked = state.apply_at(Version::new(2), now, asked).unwrap();
    assert_eq!(state.outbox().count(), 0, "the shard keeps none itself");
    assert_eq!(state.requests(&other, 9), Ok(Vec::new()));
    let request = state.requests(&area, 9).unwrap().remove(0);
    assert_eq!(request.id(), OutcallId::new(Version::new(2), 0));
    assert_eq!(request.request().unwrap().url(), "https://web.test/");
    assert_eq!(
        state.request(&area, request.key()),
        Ok(Some(request.clone()))
    );
    assert_eq!(state.request(&other, request.key()), Ok(None));
    assert_eq!(state.request(&area, b"a/x"), Ok(None));
    let own = area.strip(request.key()).unwrap();
    assert!(Inquiry::is_under(own) && !Timer::is_under(own));
    assert!(!Inquiry::is_under(b"app.timers/x"));
    let gone = Command::Kv(WriteBatch::new().delete(request.key().to_vec()));
    assert_eq!(
        state.lets(&area, &gone),
        Ok(false),
        "no writer takes it off"
    );

    // Unanswered, it is a timer a minute after it was asked for.
    let lapse = state.timers(&area, 9).unwrap().remove(0);
    let until = now.after(Duration::from_secs(60));
    assert_eq!((lapse.key(), lapse.due()), (request.key(), until));
    let (told, None) = lapse.into_command(until).unwrap() else {
        panic!("no letter");
    };
    let none = Outcalled::new(request.id(), Err(Unanswered::TimedOut));
    let handler = |outcalled: &Outcalled| {
        let sent = Outcall::to(Recipient::Later(now), b"rang");
        let handed = Call::handed(outcalled, &Sent::new(shop(), sent));
        (b"rang".to_vec(), handed.args().to_vec())
    };
    assert_eq!(handing(&told), handler(&none));

    let answer = Response::new(200, Vec::new(), b"hi".to_vec());
    let answer = Outcalled::new(request.id(), Ok(answer));
    let later = now.after(Duration::from_secs(1));
    let batch = request.answered(&answer, later).unwrap();
    let _put = command(&mut state, 3, Command::Kv(batch));
    assert_eq!(state.requests(&area, 9), Ok(Vec::new()), "awaited no more");
    let [timer] = &state.timers(&area, 9).unwrap()[..] else {
        panic!("one timer");
    };
    assert_eq!(timer.due(), later, "at once");
    let (answered, None) = timer.clone().into_command(later).unwrap() else {
        panic!("no letter");
    };
    assert_eq!(handing(&answered), handler(&answer));
}

#[test]
fn the_timers_of_an_area_and_its_requests_past_their_time_fire_in_turn() {
    let mut state = having("fetch x\nafter x");
    let [area, _] = areas();
    let _asked = ask(&mut state, 2, of(&area));
    let minute = Deadline::ZERO.after(Duration::from_secs(60));
    assert_eq!(moments(&state), [Deadline::ZERO, minute]);
    let first = state.timers(&area, 1).unwrap();
    assert_eq!(first.len(), 1, "as many as asked");
    assert_eq!(first.first().map(Timer::due), Some(Deadline::ZERO));
}

//= docs/shared-shards.md#run-apps
//# A space may wait for 64 at a time
#[test]
fn an_area_awaits_so_many_answers_at_once() {
    let [area, _] = areas();
    let mut state = having(&["fetch x"; 32].join("\n"));
    assert_eq!(ask(&mut state, 2, of(&area)), called(2, ""));
    assert_eq!(ask(&mut state, 3, of(&area)), called(3, ""));
    assert_eq!(state.requests(&area, 99).unwrap().len(), 64);
    let past = Outcome::Aborted(Abort::Overposted);
    assert_eq!(ask(&mut state, 4, of(&area)), past);
    assert_eq!(state.requests(&area, 99).unwrap().len(), 64);
    // One that asks the web for nothing goes on.
    done(&mut state, 5, (&area, version("after x")));
    assert_eq!(ask(&mut state, 6, of(&area)), called(6, ""));
}

#[test]
fn an_app_of_an_area_publishes_as_its_call_applies() {
    let [area, _] = areas();
    let mut state = having("say hello\nsay bye");
    let mut told = Vec::new();
    let asked = Command::Call(of(&area));
    let outcome = state.apply_noting(Version::new(2), Deadline::ZERO, asked, |noted| {
        if let Noted::Published(app, message) = noted {
            told.push((app.clone(), message.clone()));
        }
    });
    assert_eq!(outcome.unwrap(), called(2, ""));
    let said = |text: &str| Published::new("room", Said::Text(text.into()));
    assert_eq!(told, [(shop(), said("hello")), (shop(), said("bye"))]);
    let sizes = told.iter().map(|(_, message)| message.size());
    assert_eq!(sizes.collect::<Vec<_>>(), [9, 7], "with the channel's name");
    let bytes = Published::new("a", Said::Bytes(vec![0; 5].into()));
    assert_eq!(bytes.size(), 6);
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
fn a_call_of_a_daemon_runs_once_wherever_the_area_is() {
    let mut state = having("set n one\nall");
    let [area, other] = areas();
    let made = |to: &Prefix, position, place| {
        let turn = DaemonTurn::new(1, position, 1);
        let bot: DaemonName = "bot".parse().unwrap();
        let number = DaemonCall::new(bot.clone(), turn, [place; 32]);
        of(to).from_daemon(bot, Some(number))
    };
    let heard = |shard: &KvState| {
        let keys = shard.keys().map(Result::unwrap);
        let start = area.key(b"app.heard/");
        // One that is deleted is still there at the versions before.
        let is_there = |key: &std::borrow::Cow<'_, [u8]>| shard.get(key).unwrap().is_some();
        let ours = keys.filter(|key| key.starts_with(&start));
        ours.filter(is_there).count()
    };
    assert_eq!(ask(&mut state, 2, made(&area, 1, 1)), called(2, "one"));
    let two = || version("set n two\nall");
    let _installed = install(&mut state, 3, within(&area, two()));
    assert_eq!(ask(&mut state, 4, made(&area, 1, 1)), called(3, "one"));
    assert_eq!(ask(&mut state, 5, made(&area, 1, 2)), called(5, "two"));
    assert_eq!(heard(&state), 3, "the turn and its two calls");
    let _there = install(&mut state, 6, within(&other, two()));
    assert_eq!(ask(&mut state, 7, made(&other, 1, 1)), called(7, "two"));

    let keys: Vec<_> = state.keys().map(Result::unwrap).collect();
    let batch = keys.iter().fold(WriteBatch::new(), |batch, key| {
        batch.put(key.clone(), state.get(key).unwrap().unwrap())
    });
    let mut moved = KvState::default();
    let _put = command(&mut moved, 1, Command::Kv(batch));
    assert_eq!(ask(&mut moved, 2, made(&area, 1, 2)), called(1, "two"));
    let later = ask(&mut moved, 3, made(&area, 2, 1));
    assert_eq!(later, called(3, "two"));
    assert_eq!(heard(&moved), 2, "the turn before is over");
    let before = ask(&mut moved, 4, made(&area, 1, 2));
    assert_eq!(before, Outcome::Aborted(Abort::Unrecalled));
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
    let mut tells = Draft::new(Version::ZERO);
    tells.put(area.key(b"app/shop/x"), "v");
    tells.tell(Telling::new(area.key(b"x"), "!").unwrap());
    let Finished::Writes(tells) = tells.finish() else {
        panic!("it writes");
    };
    assert_eq!(state.lets(&area, &Command::Txn(tells)), Ok(false));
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
        assert_eq!(
            Command::decode(Level::FIRST, encoded.payload()).unwrap(),
            command
        );
        assert_eq!(command.place(), Some(&area));
        assert_eq!(command.under(&area), None, "an area holds no other");
    }
    assert_eq!(of(&area).home(), b"a/app/shop/");
    assert_eq!(of(&area).place(), Some(&area));
    let by_digest = Call::new(digest(1), Vec::new(), Vec::new());
    assert_eq!(Command::Call(by_digest.clone()).under(&area), None);
    assert_eq!(by_digest.clone().within(area), by_digest);
}

/// A version whose map of the keys that begin with `n` changed once.
const NEW: &str = "formats map 6e 1 2\nset n x";

/// Has the apps of `area` do `install`, which applies.
fn done(state: &mut KvState, version: u64, (area, change): (&Prefix, Install)) {
    let ended = install(state, version, within(area, change));
    assert_eq!(ended, Outcome::Committed(Version::new(version)));
}

/// That `shop` writes the newest format that it and the one of `body` know.
fn format_with(body: &str) -> Install {
    let digest = Digest::component(body.as_bytes());
    Install::Format {
        app: shop(),
        with: digest,
    }
}

/// `entries` of `shop`, of both areas and of the shard itself.
fn entries(entries: &[(&str, &str)]) -> Command {
    let each = entries.iter().flat_map(|(key, value)| {
        let own = format!("app/shop/{key}");
        ["", "a/", "b/"].map(|area| (format!("{area}{own}"), (*value).to_owned()))
    });
    Command::Kv(each.fold(WriteBatch::new(), |batch, (key, value)| {
        batch.put(key, value)
    }))
}

/// Two areas whose `shop` keeps `kept`, by a version that knows of no change,
/// with `body` next in the first, by the version 4.
fn changing(kept: &[(&str, &str)], body: &str) -> KvState {
    interpreting();
    let mut state = KvState::default();
    let put = command(&mut state, 1, entries(kept));
    assert_eq!(put, Outcome::Committed(Version::new(1)));
    for (at, area) in (2..).zip(&areas()) {
        done(&mut state, at, (area, version("echo")));
    }
    done(&mut state, 4, (&areas()[0], version(body)));
    state
}

/// The format of the value of `key`, one of the shard's, and the value.
fn value(state: &KvState, key: &str) -> (u32, String) {
    let kept = state.get(key.as_bytes()).unwrap().unwrap();
    let (format, value) = unmarked(&kept).unwrap();
    (format.get(), String::from_utf8(value.to_vec()).unwrap())
}

/// The moments at which the first area goes on with the data of its apps.
fn moments(state: &KvState) -> Vec<Deadline> {
    let timers = state.timers(&areas()[0], 9).unwrap();
    timers.iter().map(Timer::due).collect()
}

/// Takes the first timer of the first area off, and applies its command: what
/// it came to.
fn fire(state: &mut KvState, version: u64) -> Outcome {
    let [area, _] = areas();
    let timer = state.timers(&area, 1).unwrap().remove(0);
    let gone = WriteBatch::new().delete(timer.key().to_vec());
    let _gone = command(state, version, Command::Kv(gone));
    let (step, _none) = timer.into_command(Deadline::ZERO).unwrap();
    assert_eq!(step.place(), Some(&area));
    command(state, version.saturating_add(1), step)
}

#[test]
fn an_app_of_an_area_rewrites_its_data_step_by_step() {
    let names: Vec<String> = (0..20).map(|at| format!("n{at:02}")).collect();
    let mut kept: Vec<_> = names.iter().map(|name| (name.as_str(), "v")).collect();
    kept.push(("m", "other"));
    let body = "formats map 6e 1 2\nformats once 2\nonce 2 set did it";
    let mut state = changing(&kept, body);
    let [area, _] = areas();
    let left = |held: &KvState| {
        let apps = held.installed(&area).unwrap();
        apps.rewriting(&shop()).is_some()
    };
    assert!(!left(&state) && moments(&state).is_empty(), "nothing yet");
    done(&mut state, 5, (&area, format_with(body)));
    assert!(left(&state));
    assert_eq!(
        moments(&state),
        [Deadline::ZERO.next()],
        "at the next moment"
    );
    done(&mut state, 6, (&area, format_with(body)));
    assert_eq!(moments(&state).len(), 1, "it is to go on once");

    assert_eq!(fire(&mut state, 7), Outcome::Committed(Version::new(8)));
    let did = area.key(&[b"app/shop/".as_slice(), &group::key(b"did", b"")].concat());
    assert_eq!(state.get(&did).unwrap().as_deref(), Some(b"it".as_slice()));
    assert_eq!(
        value(&state, "a/app/shop/n00").0,
        1,
        "what is done once first"
    );
    assert_eq!(fire(&mut state, 9), Outcome::Committed(Version::new(10)));
    let ends = |held: &KvState| ["n00", "n19"].map(|n| value(held, &format!("a/app/shop/{n}")).0);
    assert_eq!(ends(&state), [2, 1], "some at a time");
    assert_eq!(fire(&mut state, 11), Outcome::Committed(Version::new(12)));
    assert_eq!(ends(&state), [2, 2]);
    assert!(
        !left(&state) && moments(&state).is_empty(),
        "nothing is left"
    );

    assert_eq!(value(&state, "a/app/shop/n07"), (2, "v+".to_owned()));
    assert_eq!(value(&state, "a/app/shop/m"), (1, "other".to_owned()));
    for other in ["b/", ""] {
        let key = format!("{other}app/shop/n07");
        assert_eq!(value(&state, &key), (1, "v".to_owned()), "{key}");
    }
}

#[test]
fn an_app_of_an_area_goes_on_past_what_was_in_its_way() {
    let mut state = changing(&[("n1", "v")], NEW);
    let [area, _] = areas();
    done(&mut state, 5, (&area, format_with(NEW)));
    let put = WriteBatch::new().put("a/app/shop/n1", "w");
    let prepared = prepare(&mut state, 6, put, None);
    assert!(matches!(prepared, Outcome::Prepared { .. }), "{prepared:?}");
    assert_eq!(fire(&mut state, 7), Outcome::Committed(Version::new(8)));
    assert_eq!(
        value(&state, "a/app/shop/n1").0,
        1,
        "a transaction holds it"
    );
    assert_eq!(moments(&state).len(), 1, "it tries again");
    let primary = Primary::new(SpaceId::DEFAULT, "a/app/shop/n1");
    let expires = Deadline::from_millis(100);
    let decide = Decide::new(TxnId::new(6), primary, expires, Decision::Abort);
    let _decided = command(&mut state, 9, Command::Decide(decide));
    assert_eq!(fire(&mut state, 10), Outcome::Committed(Version::new(11)));
    assert_eq!(value(&state, "a/app/shop/n1").0, 2);
    assert!(moments(&state).is_empty());
}

#[test]
fn an_app_of_an_area_that_stopped_goes_on_with_another_version() {
    let mut state = changing(&[("n1", "stuck")], NEW);
    let [area, _] = areas();
    done(&mut state, 5, (&area, format_with(NEW)));
    assert_eq!(fire(&mut state, 6), Outcome::Committed(Version::new(7)));
    let at = state.installed(&area).unwrap();
    let stopped = at.rewriting(&shop()).unwrap().stopped().unwrap();
    assert_eq!(stopped.at(), &Snag::Value(b"app/shop/n1".to_vec()));
    assert!(moments(&state).is_empty(), "it does not try for ever");
    let better = [NEW, "\necho"].concat();
    done(&mut state, 8, (&area, version(&better)));
    assert_eq!(moments(&state).len(), 1);

    done(&mut state, 9, (&area, Install::Removal(shop())));
    let ended = fire(&mut state, 10);
    assert_eq!(ended, Outcome::Aborted(Abort::Uninstalled));
    assert!(moments(&state).is_empty(), "nor for one that is gone");
}

#[test]
fn an_app_of_an_area_leaves_a_format_if_that_is_meant() {
    let mut state = changing(&[("n1", "v")], "echo");
    let [area, _] = areas();
    let anew = "formats map 6e 1 2!\nset n x";
    let refused = install(&mut state, 5, within(&area, version(anew)));
    assert_eq!(refused, Outcome::Aborted(Abort::Parting(Format::FIRST)));
    let leaving = Install::of((shop(), anew.into()), Debut::Leaving(Format::FIRST));
    done(&mut state, 6, (&area, leaving));
    assert_eq!(moments(&state).len(), 1);
    let _step = fire(&mut state, 7);
    assert_eq!(value(&state, "a/app/shop/n1"), (2, "v+".to_owned()));
}

#[test]
fn a_version_of_an_app_of_an_area_has_to_go_with_the_other() {
    let state = changing(&[("n1", "v")], "echo");
    let apps = state.installed(&areas()[0]).unwrap();
    let fits = |body: &str| {
        let digest = Digest::component(body.as_bytes());
        modules::keep(digest, body.as_bytes().into());
        fits_in_area(&apps, &shop(), digest)
    };
    assert_eq!(fits("set n x"), Ok(()));
    let refused = fits("formats map 6e 1 2!\nset n x");
    assert_eq!(refused, Err(Abort::Parting(Format::FIRST)));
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
    assert!(Command::decode(Level::FIRST, encoded.payload()).is_err());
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

    let Some((Command::Call(call), None)) = timer.clone().into_command(Deadline::ZERO) else {
        panic!("a call");
    };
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
    let commands = timers.into_iter().map(|it| it.into_command(Deadline::ZERO));
    assert!(commands.eq([None]), "nothing to call, and what is no timer");
}

#[test]
fn a_message_within_an_area_is_a_key_of_it_until_it_is_delivered() {
    let mut state = having("tell x");
    let [area, _] = areas();
    let now = Deadline::from_millis(5);
    let _sent = state.apply_at(Version::new(2), now, Command::Call(of(&area)));
    assert_eq!(state.outbox().count(), 0, "the shard keeps none itself");
    let timer = state.timers(&area, 9).unwrap().remove(0);
    let sent = timer.due();
    assert_eq!(sent, now, "due as it is sent");

    let named = |command: &Command| {
        let Command::Call(call) = command else {
            panic!("a call");
        };
        assert_eq!(
            (call.place(), call.app_name()),
            (Some(&area), Some(&shop()))
        );
        assert_eq!((call.caller(), call.cause()), (Caller::Shard, None));
        let procedure = call.procedure_name().unwrap();
        (
            String::from_utf8_lossy(procedure).into_owned(),
            call.args().to_vec(),
        )
    };
    let hour = Duration::from_secs(3600);
    let (call, letter) = timer.clone().into_command(sent.after(hour)).unwrap();
    assert_eq!(named(&call), ("told".to_owned(), Vec::new()));
    let reply = Ok(Interpreted::Replied(b"yes".to_vec()));
    let answer = letter.clone().unwrap().answered(reply.clone());
    let (handler, args) = named(&answer);
    assert_eq!(handler, "rang");
    assert!(args.contains(&b"yes".to_vec()), "{args:?}");

    // Its handler may have to wait for that.
    let mut waiting = state.clone();
    let gone = waiting.apply(Version::new(3), Command::Kv(timer.gone()));
    assert!(gone.is_ok());
    let later = letter.unwrap().told_later(reply, sent.next()).unwrap();
    let kept = waiting.apply(Version::new(4), Command::Kv(later));
    assert!(kept.is_ok());
    let again = waiting.timers(&area, 9).unwrap().remove(0);
    assert_eq!(again.due(), sent.next());
    assert_eq!(again.into_command(sent.next()), Some((answer, None)));

    let late = sent.after(hour).next();
    let (told, unsent) = timer.into_command(late).unwrap();
    assert_eq!(
        (named(&told).0, unsent),
        ("rang".to_owned(), None),
        "expired"
    );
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
