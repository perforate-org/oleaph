//! Apps that ask something of a daemon, and what carries that.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use lenticel_core::{JobEnd, RecordedResponse};
use lenticel_http::{JobReply, JobRequest};
use oleaph_client::{Error, Shards as _};
use oleaph_lenticel::{Courier, Outbox, Round, Told};
use oleaph_storage::{
    Abort, Call, Command, MAIL_LIFE, MailId, OutcallId, Outcalled, Outcome, Sent, Unanswered,
};
use proptest::prelude::*;

use super::apps::cluster;
use super::mailbox::{Mailboxes as _, Runner, path};
use super::{Cluster, OneShard};

/// The outbox of the one shard, as its leader has it.
#[derive(Debug, Clone)]
pub(super) struct Asking {
    shard: Arc<OneShard>,
    /// How many of the next answers fail to reach their handlers.
    busy: Arc<AtomicU64>,
}

impl Outbox for Asking {
    fn awaited(&self, id: OutcallId) -> Option<Sent> {
        self.shard.state.lock().0.awaited(id).cloned()
    }

    async fn settled(&self, mails: &[(MailId, Vec<u8>)]) -> Result<Vec<MailId>, Error> {
        let state = &self.shard.state.lock().0;
        let awaited: BTreeSet<_> = state
            .outbox()
            .filter_map(|(_, sent)| Some(sent.outcall().mail()?.posted()?.id()))
            .collect();
        let settled = mails.iter().map(|(id, _)| *id);
        Ok(settled.filter(|id| !awaited.contains(id)).collect())
    }

    async fn firm(&self) -> Result<(), Error> {
        let ticked = self.shard.apply(Command::Tick);
        ticked.map(drop).ok_or(Error::Uncertain)
    }

    async fn tell(&self, _sent: Sent, outcalled: Outcalled) -> Told {
        if OneShard::took_one(&self.busy) {
            return Told::Later;
        }
        let _told = self.shard.apply(Command::Outcalled(outcalled));
        Told::Settled
    }
}

/// What the app asks for at `path`.
pub(super) fn asked(path: &str) -> JobRequest {
    let asked = JobRequest::new("POST", path, "text").unwrap();
    asked.with_header("x-by", b"app").unwrap()
}

/// The program's answer of `status` with `body`.
fn replied(status: u16, body: &[u8]) -> JobEnd {
    let response = RecordedResponse::new(status, Vec::new(), body.to_vec());
    JobEnd::Reply(JobReply::new(response).encode())
}

type Carrying = Courier<OneShard, Asking>;

/// Apps of the shard, whose mails go to the daemon `bot`.
pub(super) struct Office {
    cluster: Cluster,
    asking: Asking,
}

impl Office {
    pub(super) fn new() -> Self {
        let cluster = cluster();
        let asking = Asking {
            shard: Arc::clone(&cluster.shard),
            busy: Arc::default(),
        };
        Self { cluster, asking }
    }

    pub(super) const fn cluster(&self) -> &Cluster {
        &self.cluster
    }

    /// Has the app ask for `path`, for its handler to keep the answer under
    /// `key`.
    pub(super) fn asks(&self, key: &str, path: &str) {
        self.asks_with(key, path, b"text");
    }

    /// The same, with `body`.
    fn asks_with(&self, key: &str, path: &str, body: &[u8]) {
        let asked = self.tries_to_ask(key, path, body);
        assert!(matches!(asked, Outcome::Called { .. }), "{asked:?}");
    }

    /// What comes of the call that asks so.
    fn tries_to_ask(&self, key: &str, path: &str, body: &[u8]) -> Outcome {
        let args = [b"bot".to_vec(), path.into(), body.to_vec()];
        let call = Call::app(
            "shop".parse().unwrap(),
            b"mail".to_vec(),
            vec![key.into()],
            args.into(),
        );
        self.cluster.shard.apply(Command::Call(call)).unwrap()
    }

    /// What the app kept under `key`.
    pub(super) fn kept(&self, key: &str) -> Option<String> {
        let state = &self.cluster.shard.state.lock().0;
        let held = state.get(format!("app/shop/{key}").as_bytes()).unwrap();
        held.map(|held| String::from_utf8(held.into_owned()).unwrap())
    }

    /// The carrier of a node that starts to lead the shard.
    pub(super) fn courier(&self) -> Carrying {
        self.courier_to(&self.cluster)
    }

    /// The same, for a mailbox that is on the shard of `home`.
    fn courier_to(&self, home: &Cluster) -> Carrying {
        Courier::new(home.mailbox("bot"), self.asking.clone())
    }

    pub(super) fn awaited(&self) -> BTreeSet<OutcallId> {
        let state = &self.cluster.shard.state.lock().0;
        state.outbox().map(|(id, _)| id).collect()
    }

    fn tries(&self, courier: &mut Carrying) -> Result<Round, Error> {
        let awaited = self.awaited();
        let round = courier.round(&awaited, self.cluster.shard.now());
        self.cluster.runtime.block_on(round)
    }

    pub(super) fn round(&self, courier: &mut Carrying) -> Round {
        self.tries(courier).unwrap()
    }

    /// Has `runner` do the oldest job: what it is asked.
    pub(super) fn does(runner: &mut Runner, body: &[u8]) -> JobRequest {
        Self::ends(runner, &replied(201, body))
    }

    /// The same, however it ends.
    fn ends(runner: &mut Runner, end: &JobEnd) -> JobRequest {
        let job = runner.begin();
        runner.end(&job, end).unwrap();
        path(&job)
    }

    /// Whether the mailbox holds nothing but which mails came.
    fn is_empty(&self) -> bool {
        self.cluster.is_empty()
    }
}

#[test]
fn an_app_gets_the_answer_of_a_daemon() {
    let office = Office::new();
    let mut courier = office.courier();
    assert_eq!(office.round(&mut courier), Round::Done, "nobody asked");
    office.asks("a", "/one");
    office.asks("b", "/two");
    assert_eq!(office.round(&mut courier), Round::Moved);
    assert_eq!(office.round(&mut courier), Round::Waiting, "nobody runs");

    let mut runner = Runner::new(&office.cluster);
    assert_eq!(Office::does(&mut runner, b"first"), asked("/one"));
    assert_eq!(office.round(&mut courier), Round::Moved);
    assert_eq!(office.kept("a").as_deref(), Some("ctx 201 first"));
    assert_eq!(office.kept("b"), None);
    assert_eq!(Office::does(&mut runner, b"second"), asked("/two"));
    assert_eq!(office.round(&mut courier), Round::Moved);
    assert_eq!(office.kept("b").as_deref(), Some("ctx 201 second"));
    assert_eq!(office.round(&mut courier), Round::Done);
    assert!(office.is_empty(), "the mailbox forgot both");
}

//= docs/apps.md#ask-a-daemon
//# The program handles each request once, and the handler runs once, whatever machine dies meanwhile.
#[test]
fn another_leader_goes_on_wherever_one_stopped() {
    let office = Office::new();
    office.asks("a", "/one");
    assert_eq!(office.round(&mut office.courier()), Round::Moved);
    office.asks("a", "/two");
    let mut second = office.courier();
    assert_eq!(office.round(&mut second), Round::Moved, "the second only");
    let mut runner = Runner::new(&office.cluster);
    assert_eq!(Office::does(&mut runner, b"1"), asked("/one"));
    assert_eq!(Office::does(&mut runner, b"2"), asked("/two"));
    assert_eq!(runner.next(), None, "each came once");

    // It tells the app, and dies before the mailbox forgets that.
    let ids: Vec<_> = office.awaited().into_iter().collect();
    for id in &ids {
        let sent = office.asking.awaited(*id).unwrap();
        let outcalled = Outcalled::new(*id, Err(Unanswered::Failed));
        let told = office.asking.tell(sent, outcalled);
        assert_eq!(office.cluster.runtime.block_on(told), Told::Settled);
    }
    assert!(!office.is_empty());
    assert_eq!(office.round(&mut office.courier()), Round::Done);
    assert!(office.is_empty(), "it found what nobody waits for");
}

#[test]
fn an_answer_whose_handler_cannot_run_now_is_handed_to_it_again() {
    let office = Office::new();
    let mut courier = office.courier();
    office.asks("a", "/one");
    assert_eq!(office.round(&mut courier), Round::Moved);
    let mut runner = Runner::new(&office.cluster);
    assert_eq!(Office::does(&mut runner, b"done"), asked("/one"));
    office.asking.busy.store(1, Ordering::Relaxed);
    assert_eq!(office.round(&mut courier), Round::Waiting);
    assert!(!office.is_empty(), "the answer is kept");
    assert_eq!(office.round(&mut courier), Round::Moved);
    assert_eq!(office.kept("a").as_deref(), Some("ctx 201 done"));
    assert!(office.is_empty());
}

//= docs/daemons.md#taking-requests-from-apps
//# the app gets one answer
#[test]
fn a_mail_answered_unnoticed_is_forgotten_too() {
    let office = Office::new();
    let mut courier = office.courier();
    office.asks("a", "/one");
    assert_eq!(office.round(&mut courier), Round::Moved);
    let mut runner = Runner::new(&office.cluster);
    assert_eq!(Office::does(&mut runner, b"done"), asked("/one"));
    // Its handler ran, but the leader was not told that it did.
    assert_eq!(office.round(&mut office.courier()), Round::Moved);
    assert_eq!(office.round(&mut courier), Round::Moved);
    assert_eq!(office.round(&mut courier), Round::Done);
    assert!(office.is_empty());
}

//= docs/apps.md#ask-a-daemon
//# A request waits for four days, or as many milliseconds as `within`
//# says, and then the handler gets `expired`.
#[test]
fn a_mail_no_daemon_answers_in_time_is_given_up() {
    let office = Office::new();
    let mut courier = office.courier();
    office.asks("a", "/one");
    assert_eq!(office.round(&mut courier), Round::Moved);
    office
        .cluster
        .pass(MAIL_LIFE.saturating_sub(Duration::from_secs(1)));
    assert_eq!(office.round(&mut courier), Round::Waiting, "not yet");
    office.cluster.pass(Duration::from_secs(2));
    assert_eq!(office.round(&mut courier), Round::Moved);
    assert_eq!(office.kept("a").as_deref(), Some("ctx Expired"));
    assert_eq!(Runner::new(&office.cluster).next(), None);
    assert!(office.is_empty());
}

#[test]
fn an_answer_longer_than_the_app_takes_is_not_handed_to_it() {
    let office = Office::new();
    let mut courier = office.courier();
    office.asks("a", "/one");
    office.asks("b", "/two");
    assert_eq!(office.round(&mut courier), Round::Moved);
    let mut runner = Runner::new(&office.cluster);
    let _one = Office::does(&mut runner, &[b'x'; 1024]);
    let _two = Office::does(&mut runner, &[b'x'; 1025]);
    assert_eq!(office.round(&mut courier), Round::Moved);
    assert_eq!(office.kept("a").map(|kept| kept.len()), Some(1024 + 8));
    assert_eq!(office.kept("b").as_deref(), Some("ctx TooLarge"));
}

//= docs/daemons.md#taking-requests-from-apps
//# Requests come one at a time, those of one shard in the order the app sent them.
#[test]
fn many_mails_come_in_order_and_while_answers_are_lost() {
    let office = Office::new();
    let mut courier = office.courier();
    for at in 0..300 {
        office.asks("a", &format!("/{at}"));
    }
    office.cluster.shard.lose_next_answer();
    assert!(
        office.tries(&mut courier).is_err(),
        "nobody knows if it came"
    );
    assert_eq!(office.round(&mut courier), Round::Moved);
    let mut runner = Runner::new(&office.cluster);
    for at in 0..300 {
        assert_eq!(Office::does(&mut runner, b"ok"), asked(&format!("/{at}")));
    }
    assert_eq!(runner.next(), None, "each came once");
    while office.round(&mut courier) != Round::Done {}
    assert!(office.is_empty() && office.awaited().is_empty());
}

#[test]
fn a_courier_brings_no_more_at_once_than_a_write_takes() {
    let writes = |body: &[u8]| {
        let office = Office::new();
        for number in 0..12 {
            office.asks_with("a", &format!("/{number}"), body);
        }
        let version = || office.cluster.shard.state.lock().0.version().get();
        let before = version();
        assert_eq!(office.round(&mut office.courier()), Round::Moved);
        version().abs_diff(before)
    };
    let (small, large) = (writes(b"text"), writes(&vec![b'x'; 120 << 10]));
    assert!(small < large, "{small} and {large}");
}

//= docs/daemons.md#taking-requests-from-apps
//# the app is told
//# that the daemon gave up
//= docs/daemons.md#taking-requests-from-apps
//# Any response of the program, also a `500`, is an answer.
#[test]
fn an_app_learns_whether_the_program_answered_or_was_given_up_on() {
    let office = Office::new();
    let mut courier = office.courier();
    office.asks("a", "/one");
    office.asks("b", "/two");
    assert_eq!(office.round(&mut courier), Round::Moved);
    let mut runner = Runner::new(&office.cluster);
    let _one = Office::ends(&mut runner, &replied(500, b"oh no"));
    let _two = Office::ends(&mut runner, &JobEnd::GivenUp);
    assert_eq!(office.round(&mut courier), Round::Moved);
    assert_eq!(office.kept("a").as_deref(), Some("ctx 500 oh no"));
    assert_eq!(office.kept("b").as_deref(), Some("ctx GivenUp"));
}

//= docs/apps.md#ask-a-daemon
//# A call that would add more fails with
//# `429` and writes nothing.
#[test]
fn a_call_that_asks_for_more_than_there_is_room_for_writes_nothing() {
    let office = Office::new();
    let body = vec![b'x'; 120 << 10];
    let fits = (0..1000).take_while(|_| {
        let before = office.awaited().len();
        let asked = office.tries_to_ask("a", "/one", &body);
        let full = asked == Outcome::Aborted(Abort::Overposted);
        assert_eq!(office.awaited().len().abs_diff(before), usize::from(!full));
        !full
    });
    let mebibytes = fits.count().saturating_mul(120) >> 10;
    assert!((62..=64).contains(&mebibytes), "{mebibytes}");
}

/// What happens between an app and a daemon on two shards.
#[derive(Debug, Clone, Copy)]
enum Step {
    /// The app asks for something.
    Ask,
    /// The courier goes its round, while the next waits for the disks of the
    /// app's shard, and of the mailbox's, come to nothing.
    Round { app: u64, home: u64 },
    /// Another leader has a courier of its own.
    Lead,
    /// A runner does a job.
    Do,
    /// The power of the app's shard goes, and that of its leader.
    AppLosesPower,
    /// The power of the mailbox's shard goes.
    MailboxLosesPower,
}

/// How many waits for the disks come to nothing.
fn idle() -> impl Strategy<Value = u64> {
    prop_oneof![6 => Just(0), 1 => 1..3_u64]
}

fn steps() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => Just(Step::Ask),
        6 => (idle(), idle()).prop_map(|(app, home)| Step::Round { app, home }),
        1 => Just(Step::Lead),
        3 => Just(Step::Do),
        1 => Just(Step::AppLosesPower),
        1 => Just(Step::MailboxLosesPower),
    ]
}

/// Has a runner at `home` do the oldest job, if there is one.
fn does_one(home: &Cluster) {
    let mut runner = Runner::new(home);
    if runner.next().is_some() {
        let _asked = Office::does(&mut runner, b"done");
    }
}

#[test]
fn a_courier_goes_by_what_it_finds_in_the_mailbox_once_the_disks_hold_it() {
    let (office, home) = (Office::new(), Cluster::new());
    office.asks("a", "/one");
    home.shard.idle.store(1, Ordering::Relaxed);
    let brought = office.tries(&mut office.courier_to(&home));
    assert!(brought.is_err(), "no disk may hold the mail");
    let mut next = office.courier_to(&home);
    assert_eq!(office.round(&mut next), Round::Waiting, "it is there");
    home.shard.lose_power();
    does_one(&home);
    assert_eq!(office.round(&mut next), Round::Moved, "and it stayed");
    assert_eq!(office.awaited().len(), 0);
}

proptest! {
    #[test]
    fn a_power_loss_on_either_side_loses_no_mail(
        steps in prop::collection::vec(steps(), 1..40),
    ) {
        let (office, home) = (Office::new(), Cluster::new());
        let app = &office.cluster.shard;
        let mut courier = office.courier_to(&home);
        for step in steps {
            match step {
                Step::Ask => office.asks("a", "/one"),
                Step::Round { app: one, home: other } => {
                    app.idle.store(one, Ordering::Relaxed);
                    home.shard.idle.store(other, Ordering::Relaxed);
                    let _round = office.tries(&mut courier);
                    app.idle.store(0, Ordering::Relaxed);
                    home.shard.idle.store(0, Ordering::Relaxed);
                }
                Step::Lead => courier = office.courier_to(&home),
                Step::Do => does_one(&home),
                Step::AppLosesPower => {
                    app.lose_power();
                    courier = office.courier_to(&home);
                }
                Step::MailboxLosesPower => home.shard.lose_power(),
            }
        }
        for _ in 0..50 {
            let _round = office.round(&mut courier);
            does_one(&home);
        }
        prop_assert!(office.awaited().is_empty(), "each got an answer");
        // An end that the mailbox forgot, and its power loss brought back, is
        // for the next leader's courier to find.
        let _round = office.round(&mut office.courier_to(&home));
        prop_assert!(home.is_empty(), "and the mailbox forgot them");
    }
}
