//! What the calls of an app leave to be logged, and who is given it. Every
//! test of this binary runs with the same interpreter and the same scribe.
#![expect(
    clippy::unwrap_used,
    clippy::missing_assert_message,
    reason = "a helper of a test fails like the test itself"
)]

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use criterion as _;
use oleaph_logs::{Outcome as Ended, RequestId, Trigger};
use oleaph_storage::{
    Ahead, AppName, Body, Call, Calling, Claim, Command, Config, DaemonCall, DaemonName,
    DaemonTurn, Deadline, Delivery, Digest, Duty, End, Incoming, Install, Interpret, Interpreted,
    KvState, Language, Level, Library, Lines, LogEntry, Method, Noted, Outcome, Place, Prefix,
    Primary, Response, Scout, Scribe, Shown, SpaceId, Span, Spans, TxnId, Version,
};

/// An app that prints its arguments and replies, but for the procedure
/// `fail`, and answers every request with status 201.
struct Talker;

impl Interpret for Talker {
    fn interpret(
        &self,
        _body: Body<'_>,
        call: &Call,
        session: &mut Calling<'_, '_>,
    ) -> Interpreted {
        let mut lines = Lines::NONE;
        for arg in call.args() {
            lines.push(Level::Info, &String::from_utf8_lossy(arg));
        }
        session.ran(7, lines);
        match call.procedure_name() {
            Some(b"fail") => Interpreted::Failed(b"no such page".to_vec()),
            _ => Interpreted::Replied(Vec::new()),
        }
    }

    fn visit(
        &self,
        _body: Body<'_>,
        _call: &Call,
        _incoming: Incoming,
        session: &mut Calling<'_, '_>,
    ) -> Result<Response, Vec<u8>> {
        let mut lines = Lines::NONE;
        lines.push(Level::Error, "seen");
        session.ran(0, lines);
        Ok(Response::new(201, Vec::new(), Vec::new()))
    }

    fn own(
        &self,
        _duty: Duty,
        body: Body<'_>,
        call: &Call,
        session: &mut Calling<'_, '_>,
    ) -> Option<Interpreted> {
        let told = call.args().iter().any(|arg| !arg.is_empty());
        told.then(|| self.interpret(body, call, session))
    }

    fn register(&self, _code: &[u8]) -> Result<Library, String> {
        Err("no libraries".to_owned())
    }
}

/// Keeps what it is given, by the name of the app.
#[derive(Debug, Default)]
struct Kept(Mutex<Vec<(Place, String, LogEntry)>>);

impl Scribe for Kept {
    fn log(&self, place: Place, app: &AppName, entry: LogEntry) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.push((place, app.to_string(), entry));
    }
}

/// The scribe of this process, which it holds for good.
fn scribe() -> &'static Kept {
    static KEPT: OnceLock<Arc<Kept>> = OnceLock::new();
    KEPT.get_or_init(|| {
        let _given = oleaph_storage::interpret_with(Language::Wasm, Arc::new(Talker));
        let kept = Arc::new(Kept::default());
        let scribe: Arc<dyn Scribe> = Arc::<Kept>::clone(&kept);
        oleaph_storage::log_with(Arc::downgrade(&scribe)).unwrap();
        kept
    })
}

fn shop() -> AppName {
    "shop".parse().unwrap()
}

const BODY: &[u8] = b"talker";
const NOW: Deadline = Deadline::from_millis(5_000);

/// A shard with the app installed.
fn shard() -> KvState {
    let _scribe = scribe();
    let mut state = KvState::default();
    let _installed = state.apply(Version::new(1), Command::Install(app()));
    state
}

/// The install of the app.
fn app() -> Install {
    Install::App {
        app: shop(),
        body: BODY.to_vec(),
    }
}

/// What `command` leaves to be logged on `state`, and what it came to.
fn told(state: &mut KvState, command: Command) -> (Outcome, Vec<LogEntry>) {
    let mut told = Vec::new();
    let next = Version::new(state.version().get().saturating_add(1));
    let outcome = state.apply_noting(next, NOW, command, |noted| {
        if let Noted::Logged(app, entry) = noted {
            assert_eq!(app, &shop());
            told.push(entry.clone());
        }
    });
    (outcome.unwrap(), told)
}

fn call(name: &str, args: &[&str]) -> Call {
    let args = args.iter().map(|arg| arg.as_bytes().to_vec()).collect();
    Call::app(shop(), name.into(), Vec::new(), args)
}

/// The one entry `call` leaves.
fn left(call: Call) -> LogEntry {
    let (outcome, mut told) = told(&mut shard(), Command::Call(call));
    assert!(matches!(outcome, Outcome::Called { .. }), "{outcome:?}");
    assert_eq!(told.len(), 1);
    told.pop().unwrap()
}

#[test]
fn a_procedure_that_prints_leaves_its_lines_and_what_it_came_to() {
    let entry = left(call("add", &["one", "two"]));
    let lines = entry.lines().iter();
    let lines: Vec<_> = lines.map(|line| (line.level(), line.text())).collect();
    assert_eq!(lines, [(Level::Info, "one"), (Level::Info, "two")]);
    assert_eq!(entry.outcome(), &Ended::Done);
    let work = entry.work();
    assert_eq!((work.trigger(), work.asked()), (Trigger::Procedure, "add"));
    let version = work.version().unwrap();
    assert_eq!(version.as_slice(), Digest::component(BODY).bytes());
    assert_eq!((entry.at().millis(), entry.fuel()), (NOW.millis(), 7));
}

#[test]
fn a_call_that_prints_nothing_is_logged_only_when_it_fails() {
    let (_, quiet) = told(&mut shard(), Command::Call(call("add", &[])));
    assert_eq!(quiet, []);
    let failed = left(call("fail", &[]));
    let why = Ended::Failed("no such page".to_owned());
    assert_eq!(failed.outcome(), &why);
}

/// What is asked for after the path may be secret.
//= docs/apps.md#read-its-logs
//# The query of a URL is never kept
#[test]
fn a_request_leaves_its_path_without_its_query() {
    let shown = Shown::from(shop());
    let asked = Incoming::new(Method::Get, "/pay?card=4242", Vec::new(), Vec::new());
    let entry = left(Call::web(shown, &asked).unwrap());
    let work = entry.work();
    assert_eq!((work.trigger(), work.asked()), (Trigger::Http, "/pay"));
    assert_eq!(entry.outcome(), &Ended::Answered(201));
}

/// With a number of its own, as one made in a turn, or without.
#[test]
fn a_call_of_a_daemon_is_told_from_one_of_a_client() {
    let bot: DaemonName = "bot".parse().unwrap();
    let numbered = DaemonCall::new(bot.clone(), DaemonTurn::new(1, 2, 3), [4; 32]);
    for number in [None, Some(numbered)] {
        let entry = left(call("add", &["x"]).from_daemon(bot.clone(), number));
        let work = entry.work();
        assert_eq!((work.trigger(), work.asked()), (Trigger::Daemon, "add"));
    }
}

#[test]
fn what_an_app_prints_as_it_is_set_up_is_logged() {
    let _scribe = scribe();
    let mut state = KvState::default();
    let config = Install::Config {
        app: shop(),
        config: Config::new(b"yen".to_vec()).unwrap(),
    };
    let _told = state.apply(Version::new(1), Command::Install(config));
    let (outcome, logged) = told(&mut state, Command::Install(app()));
    assert!(matches!(outcome, Outcome::Committed(_)), "{outcome:?}");
    let [entry] = logged.as_slice() else {
        panic!("{logged:?}");
    };
    assert_eq!(entry.work().trigger(), Trigger::Setup);
    let said: Vec<_> = entry.lines().iter().map(oleaph_logs::Line::text).collect();
    assert_eq!(said, ["yen"]);
}

/// Every replica gives a call the same number, and another to another.
#[test]
fn a_message_has_its_own_number_and_each_call_another() {
    let delivery = Delivery::of(b"m", Deadline::from_millis(9_000));
    let sent = left(call("add", &["x"]).delivering(delivery));
    assert_eq!(sent.work().trigger(), Trigger::Message);
    let id = delivery.id().bytes().first_chunk().copied().unwrap();
    assert_eq!(sent.request(), RequestId::hashed(id));
    let (one, again) = (left(call("add", &["x"])), left(call("add", &["x"])));
    assert_eq!(one.request(), again.request());
    assert_ne!(one.request(), left(call("add", &["y"])).request());
    assert_ne!(one.request(), RequestId::hashed([0; 16]));
}

/// Each of the shards runs a call across them: the first tells of it.
#[test]
fn a_call_across_shards_is_logged_by_the_first_of_them() {
    let middle = b"app/shop/m".to_vec();
    let spans = [
        Span::new("", End::Before(middle.clone())).unwrap(),
        Span::new(middle, End::Unbounded).unwrap(),
    ];
    let shards = spans.map(|span| (Spans::from(span), Version::new(1)));
    let made = (SpaceId::DEFAULT, call("add", &["far"]));
    let ran = (Digest::component(BODY).into(), NOW);
    let claim = Claim::new(made, ran, Scout::default(), shards.to_vec()).unwrap();
    let logged = [0, 1].map(|place| {
        let primary = Primary::new(SpaceId::DEFAULT, "app/shop/a");
        let txn = (TxnId::new(9), primary, Deadline::from_millis(9_000));
        let ahead = Ahead::new(txn, claim.clone(), place).unwrap();
        let (outcome, told) = told(&mut shard(), Command::Ahead(Box::new(ahead)));
        assert!(matches!(outcome, Outcome::Prepared { .. }), "{outcome:?}");
        told.len()
    });
    assert_eq!(logged, [1, 0]);
}

#[test]
fn the_scribe_is_given_the_entry_with_where_it_ran() {
    let entry = left(call("add", &["given"]));
    let (on, area) = ((SpaceId::new(4), 12), Prefix::new("a/"));
    oleaph_storage::log(on, (None, &shop()), entry.clone());
    oleaph_storage::log(on, (Some(&area), &shop()), entry.clone());
    let kept = std::mem::take(&mut *scribe().0.lock().unwrap());
    let part = Place::Area {
        shard: 12,
        prefix: b"a/"[..].into(),
    };
    let given =
        [Place::Space(4), part].map(|place| (place, "shop".to_owned(), entry.clone().on(12)));
    assert_eq!(kept, given);
}

#[test]
fn a_process_has_one_scribe() {
    let _first = scribe();
    let other: Arc<dyn Scribe> = Arc::new(Kept::default());
    assert!(oleaph_storage::log_with(Arc::downgrade(&other)).is_err());
}

#[test]
fn a_call_of_an_app_of_an_area_leaves_what_it_prints() {
    let mut state = shard();
    let area = Prefix::new("a/");
    let install = Command::Install(app()).under(&area).unwrap();
    let _installed = state.apply(Version::new(2), install);
    let asked = Command::Call(call("sell", &["one pear"]));
    let (outcome, told) = told(&mut state, asked.clone().under(&area).unwrap());
    assert!(matches!(outcome, Outcome::Called { .. }), "{outcome:?}");
    let (_, own) = self::told(&mut state, asked);
    let said = |entries: &[LogEntry]| {
        let lines = entries.iter().flat_map(|entry| entry.lines().iter());
        lines.map(|line| line.text().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(said(&told), ["one pear"]);
    assert_eq!(said(&own), ["one pear"], "one of the shard's own does too");
}
