//! What apps ask of a daemon, in its mailbox.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use futures_util::future::join;
use lenticel_conformance::{JobCall, does_jobs_like_memory, job_calls};
use lenticel_core::{
    CursorAdvance, Draft, Generation, InputPos, Job, JobEnd, PlotError, PlotStore as _,
    RecordedResponse, TurnCommit, TurnId, TurnOrigin, TurnTrigger,
};
use lenticel_http::{JobReply, JobRequest};
use oleaph_client::Shards as _;
use oleaph_lenticel::{DaemonName, Letter, OleaphMailbox, OleaphPlot, Running};
use oleaph_shard::SpaceId;
use oleaph_storage::{MailId, Method, Request, Response, Unanswered};
use proptest::prelude::*;

use super::{Cluster, OneShard};

proptest! {
    #[test]
    fn does_jobs_like_a_memory_plot(calls in prop::collection::vec(job_calls(), 1..60)) {
        does_jobs_like_memory(&mut Cluster::new().plot("bot"), &never_again(calls));
    }
}

/// `calls` without those that leave a job by a name that was forgotten: no
/// two jobs have the same.
fn never_again(mut calls: Vec<JobCall>) -> Vec<JobCall> {
    let mut forgotten = BTreeSet::new();
    calls.retain(|call| match call {
        JobCall::Leave(job) => !forgotten.contains(job),
        JobCall::Forget(job) => {
            let _new = forgotten.insert(*job);
            true
        }
        JobCall::Plot(_) | JobCall::Find(_) | _ => true,
    });
    calls
}

/// The mail of `number` in the line of these bytes.
fn mail(line: u8, number: u64) -> MailId {
    let mut bytes = [line; MailId::LEN];
    bytes[16..].copy_from_slice(&number.to_be_bytes());
    MailId::from(bytes)
}

/// The mail `id`, which asks for what its number says.
fn letter(id: MailId) -> Letter {
    let request = Request::new(Method::Post, &format!("/{}?a=b", id.number()), 10)
        .with_headers(vec![("x-by".into(), b"app".to_vec())])
        .with_body(b"text".to_vec());
    Letter::new(id, b"home".to_vec(), &request)
}

/// What the tests do with the mailboxes of a cluster.
pub(super) trait Mailboxes {
    fn mailbox(&self, daemon: &str) -> OleaphMailbox<OneShard>;

    /// Brings `mails` to the daemon `bot`.
    fn bring(&self, mails: &[MailId]);

    /// What came of the mail `id` to `bot`.
    fn came_of(&self, id: MailId) -> Option<Result<Response, Unanswered>>;

    /// Whether the mailboxes hold nothing but which mails came.
    fn is_empty(&self) -> bool;
}

impl Mailboxes for Cluster {
    fn mailbox(&self, daemon: &str) -> OleaphMailbox<OneShard> {
        let daemon: DaemonName = daemon.parse().unwrap();
        OleaphMailbox::new(Arc::clone(&self.shard), SpaceId::DEFAULT, &daemon)
    }

    fn bring(&self, mails: &[MailId]) {
        let letters: Vec<_> = mails.iter().copied().map(letter).collect();
        let mailbox = self.mailbox("bot");
        self.runtime.block_on(mailbox.bring(&letters)).unwrap();
    }

    fn came_of(&self, id: MailId) -> Option<Result<Response, Unanswered>> {
        let mailbox = self.mailbox("bot");
        let mut came = self.runtime.block_on(mailbox.came_of(&[id])).unwrap();
        came.pop().flatten()
    }

    fn is_empty(&self) -> bool {
        let state = &self.shard.state.lock().0;
        let latest = state.latest_by(self.shard.now());
        let keys = latest.range(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded);
        let kept = keys.filter(|entry| {
            let (key, _) = entry.as_ref().unwrap();
            let has = |name: &[u8]| key.windows(name.len()).any(|part| part == name);
            has(b"__mail:over") || has(b"__mail:at") || has(b"__mail:wait")
        });
        kept.count() == 0
    }
}

/// A runner of the daemon.
pub(super) struct Runner {
    plot: OleaphPlot<OneShard>,
    generation: Generation,
    position: InputPos,
}

impl Runner {
    pub(super) fn new(cluster: &Cluster) -> Self {
        let mut plot = cluster.plot("bot");
        let claimed = plot.claim().unwrap();
        Self {
            plot,
            generation: claimed.generation(),
            position: claimed.input_pos(),
        }
    }

    pub(super) fn running(&self) -> Running {
        self.plot.running()
    }

    pub(super) fn next(&mut self) -> Option<Job> {
        self.plot.next_job(self.generation).unwrap()
    }

    pub(super) fn begin(&mut self) -> Job {
        let job = self.next().unwrap();
        let trigger = TurnTrigger::Job(job.id().clone());
        let opened = self.plot.open_turn(self.generation, self.position, trigger);
        let _opened = opened.unwrap();
        job
    }

    /// Ends the turn that is at `job`, whose program stored that it ran.
    pub(super) fn end(&mut self, job: &Job, end: &JobEnd) -> Result<(), PlotError> {
        let next = InputPos::new(self.position.get().saturating_add(1));
        let advance = CursorAdvance::try_new(self.position, next)?;
        let turn = TurnId::after(self.position).map_err(|_| PlotError::GenerationOverflow)?;
        let mut draft = Draft::new();
        draft.put(b"ran".to_vec(), job.payload().to_vec());
        let origin = TurnOrigin::Job(job.id(), end);
        let commit = TurnCommit::new(self.generation, turn, advance, origin, &draft);
        self.plot.commit_turn(&commit)?;
        self.position = next;
        Ok(())
    }
}

fn reply(body: &[u8]) -> JobEnd {
    let headers = vec![("x-kind".to_owned(), b"short".to_vec())];
    let response = RecordedResponse::new(201, headers, body.to_vec());
    JobEnd::Reply(JobReply::new(response).encode())
}

/// Which request `job` is.
pub(super) fn path(job: &Job) -> JobRequest {
    JobRequest::decode(job.payload()).unwrap()
}

fn asks(number: u64) -> JobRequest {
    let asked = JobRequest::new("POST", &format!("/{number}?a=b"), "text").unwrap();
    asked.with_header("x-by", b"app").unwrap()
}

#[test]
fn mails_are_done_once_and_in_order_however_often_they_are_brought() {
    let cluster = Cluster::new();
    let (one, two, three) = (mail(1, 1), mail(1, 2), mail(1, 3));
    cluster.bring(&[one, two]);
    cluster.bring(&[one, two, three]);
    let mut runner = Runner::new(&cluster);
    for id in [one, two, three] {
        cluster.bring(&[one, two, three]);
        assert_eq!(cluster.came_of(id), None, "it waits");
        let job = runner.begin();
        assert_eq!(path(&job), asks(id.number()));
        runner.end(&job, &reply(b"done")).unwrap();
        let headers = vec![("x-kind".into(), b"short".to_vec())];
        let told = Response::new(201, headers, b"done".to_vec());
        assert_eq!(cluster.came_of(id), Some(Ok(told)));
    }
    let mailbox = cluster.mailbox("bot");
    cluster.runtime.block_on(async {
        let home = || b"home".to_vec();
        let untold = [one, two, three].map(|id| (id, home()));
        assert_eq!(mailbox.untold().await.unwrap(), untold);
        mailbox.forget(&[one, three]).await.unwrap();
        assert_eq!(mailbox.untold().await.unwrap(), [(two, home())]);
        assert_eq!(mailbox.came_of(&[one, three]).await.unwrap(), [None, None]);
    });
    cluster.bring(&[one, two, three]);
    assert_eq!(runner.next(), None, "a late copy");
}

#[test]
fn a_mail_that_comes_after_a_greater_number_is_no_copy() {
    let cluster = Cluster::new();
    cluster.bring(&[mail(1, 3), mail(2, 1)]);
    let mailbox = cluster.mailbox("bot");
    let asked = [mail(1, 1), mail(1, 3), mail(2, 1), mail(2, 2), mail(3, 1)];
    let missing = cluster.runtime.block_on(mailbox.missing(&asked)).unwrap();
    assert_eq!(missing, [mail(1, 1), mail(2, 2), mail(3, 1)]);
    cluster.bring(&[mail(1, 1)]);
    let mut runner = Runner::new(&cluster);
    for number in [3, 1, 1] {
        let job = runner.begin();
        assert_eq!(path(&job), asks(number));
        runner.end(&job, &JobEnd::GivenUp).unwrap();
    }
    assert_eq!(cluster.came_of(mail(1, 1)), Some(Err(Unanswered::GivenUp)));
}

#[test]
fn a_mail_that_expired_cannot_be_done_any_more() {
    let cluster = Cluster::new();
    let (first, second) = (mail(1, 1), mail(1, 2));
    cluster.bring(&[first, second]);
    let mut runner = Runner::new(&cluster);
    let job = runner.begin();
    let mailbox = cluster.mailbox("bot");
    let expire = |id| cluster.runtime.block_on(mailbox.expire(id, b"home"));
    expire(first).unwrap();
    // Its app may know by now, and the mailbox no more.
    assert_eq!(cluster.came_of(first), Some(Err(Unanswered::Expired)));
    cluster.runtime.block_on(mailbox.forget(&[first])).unwrap();
    let ended = runner.end(&job, &reply(b"late"));
    let gone = PlotError::JobGone {
        id: job.id().clone(),
    };
    assert_eq!(ended, Err(gone));
    assert_eq!(runner.plot.read(b"ran").unwrap(), None, "nothing is kept");

    let mut heir = Runner::new(&cluster);
    let next = heir.begin();
    assert_eq!(path(&next), asks(2), "the next one");
    heir.end(&next, &reply(b"in time")).unwrap();
    expire(second).unwrap();
    let came = cluster.came_of(second).unwrap();
    assert!(came.is_ok(), "one that is done does not expire: {came:?}");
}

#[test]
fn an_unfinished_job_comes_first_after_a_crash() {
    let cluster = Cluster::new();
    cluster.bring(&[mail(1, 1), mail(1, 2)]);
    let first = Runner::new(&cluster).begin();
    let mut next = Runner::new(&cluster);
    assert_eq!(next.begin(), first);
    next.end(&first, &reply(b"done")).unwrap();
    assert_eq!(path(&next.begin()), asks(2));
}

#[test]
fn a_job_that_was_handed_out_is_not_looked_up_again() {
    let cluster = Cluster::new();
    cluster.bring(&[mail(1, 1)]);
    let mut runner = Runner::new(&cluster);
    let asked = || cluster.shard.asked.load(Ordering::Relaxed);
    let before = asked();
    let _found = runner.next();
    let to_find = asked().saturating_sub(before);
    let _begun = runner.begin();
    let to_begin = asked().saturating_sub(before.saturating_add(to_find.saturating_mul(2)));
    assert_eq!(to_begin, 1, "the write alone");
}

#[test]
fn a_request_that_cannot_be_made_still_gets_an_answer() {
    let cluster = Cluster::new();
    let request = Request::new(Method::Get, "no path", 10);
    let letter = Letter::new(mail(1, 1), Vec::new(), &request);
    let mailbox = cluster.mailbox("bot");
    cluster.runtime.block_on(mailbox.bring(&[letter])).unwrap();
    let job = Runner::new(&cluster).begin();
    assert!(JobRequest::decode(job.payload()).is_err(), "as none");
}

/// Brings `letters` however often others come first.
async fn insist(mailbox: &OleaphMailbox<OneShard>, letters: &[Letter]) {
    while mailbox.bring(letters).await.is_err() {}
}

#[test]
fn leaders_that_bring_at_the_same_time_lose_nothing() {
    let cluster = Cluster::new();
    let mailbox = Arc::new(cluster.mailbox("bot"));
    let leaders = (1..=4).map(|line| {
        let mailbox = Arc::clone(&mailbox);
        let mails = (1..=20).map(move |number| mail(line, number));
        cluster.runtime.spawn(async move {
            for letters in mails.map(|id| [letter(id)]) {
                insist(&mailbox, &letters).await;
            }
        })
    });
    for leader in leaders.collect::<Vec<_>>() {
        cluster.runtime.block_on(leader).unwrap();
    }
    let mut runner = Runner::new(&cluster);
    let mut done = 0;
    while runner.next().is_some() {
        let job = runner.begin();
        runner.end(&job, &reply(b"done")).unwrap();
        done += 1;
    }
    assert_eq!(done, 80);
}

#[test]
fn a_leader_that_another_came_before_looks_again() {
    let cluster = Cluster::new();
    let (one, two) = (cluster.mailbox("bot"), cluster.mailbox("bot"));
    let (first, second) = ([letter(mail(1, 1))], [letter(mail(2, 1))]);
    let both = join(one.bring(&first), two.bring(&second));
    let (first, second) = cluster.runtime.block_on(both);
    first.and(second).unwrap();
}
