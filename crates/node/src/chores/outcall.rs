//! Sending what the apps of the shards this node leads asked for.
//!
//! A call of an app may ask for HTTP requests, send messages to other
//! apps of its space, and set timers; the shard keeps each in its
//! outbox until an answer applies. The leader of each shard looks at its outbox every
//! [`EVERY`], sends each request or message it is not sending already,
//! and hands what came back, or why nothing did, to the handler the app
//! named, which runs across shards when its keys, or what it reaches of the
//! graph, lie on several: as it commits, the outbox awaits no answer any
//! more. A handler that cannot run is dropped with its answer
//! ([`Command::Outcalled`]). A request whose answer did not apply, as when
//! leadership moved, is sent again by whoever leads next, with the same
//! `Idempotency-Key`; a message is delivered again, and the shard that
//! took it answers with its first reply. A message that could not be
//! delivered yet, as when its shard had no leader, is tried again on a
//! later look. Each goes only once no power loss can take back that it was
//! asked for, however often the shard syncs its disks ([`Replica::firm`]):
//! nobody else would know it then, and another might get its id. A timer fires
//! once this node's clock reaches its moment; a firing that applies before the
//! shard's clock does is tried again.
//!
//! A BFT shard has no leader its members would take the word of. Its
//! members fire its timers and deliver its messages themselves, several
//! send each request, and one after another carries the messages for keys of
//! another shard there, and the replies back, each time with one proof of its
//! shard for many. A
//! handler whose keys lie on several shards one after another runs across
//! them, with the answer the members agreed on or the message they were
//! shown. So that a message waits for no more than its shard's word, they
//! look as soon as the shard's ledger moves too ([`rounds`]).
//!
//! An app of a space that shares its shard with others reaches what the world
//! does and nothing of this node's network, whatever places its owner lists
//! ([`Allowed::by_guest`]).

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use futures_util::FutureExt as _;
use futures_util::future::{BoxFuture, Shared};
use oleaph_bft::{Due, Letter, Question, Turn};
use oleaph_client::{Client, Direct, Error};
use oleaph_consensus::{Duty, Replicated as _, Watched as _};
use oleaph_http::{Allowed, Sender};
use oleaph_lenticel::Told;
use oleaph_net::{Inbox, Near, Replica, Wall};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{
    Abort, Call, Command, Deadline, Destinations, Interpreted, OutcallId, Outcalled, Outcome,
    Recipient, Replied, Request, Sent, Unanswered,
};

use crate::NodeError;
use crate::charter::Committees;

/// How often a leader looks at its shards' outboxes.
pub const EVERY: Duration = Duration::from_millis(100);

/// What sends the requests of apps, which reaches the models that the file
/// `models` lists, if there is one.
///
/// # Errors
///
/// When the file does not read, or TLS refuses its configuration.
pub fn sender(models: Option<&Path>) -> Result<Sender, NodeError> {
    let read = |path: &Path| {
        let models = std::fs::read_to_string(path)?;
        models.parse().map_err(|error| NodeError::Models {
            path: path.to_path_buf(),
            error,
        })
    };
    let models = models.map(read).transpose()?;
    Ok(Sender::new(models.unwrap_or_default())?)
}

/// The outcalls this node is sending, and what sends them.
#[derive(Debug)]
pub struct Sending {
    sender: Sender,
    late: shared::Late,
    client: Arc<Client<Near, Wall>>,
    flying: Flying,
    couriers: mails::Couriers,
}

impl Sending {
    /// Sends requests with `sender` and messages with `client`, nothing
    /// in flight yet.
    #[must_use]
    pub fn new(sender: Sender, client: Client<Near, Wall>) -> Self {
        Self {
            sender,
            late: shared::Late::default(),
            client: Arc::new(client),
            flying: Flying::default(),
            couriers: mails::Couriers::default(),
        }
    }

    /// Starts sending each outcall the shards this node leads await and it is
    /// not sending yet, and has couriers carry those to daemons.
    fn look(&mut self, inbox: &Inbox) {
        let led = led(inbox);
        self.couriers.look(&led, &self.client);
        let now = Deadline::of(SystemTime::now());
        for replica in led {
            let (space, destinations, outbox) = replica.read_local(|state| {
                let kv = state.kv();
                let outbox: Vec<(OutcallId, Sent, Recipient)> = kv
                    .outbox()
                    .filter(|(_, sent)| sent.outcall().mail().is_none())
                    .filter_map(|(id, sent)| Some((id, sent.clone(), sent.outcall().sending(now)?)))
                    .collect();
                (state.shard().space(), kv.destinations().clone(), outbox)
            });
            let shard = replica.shard_id();
            let starts = outbox.into_iter().filter_map(|(id, sent, awaited)| {
                let flight = self.flying.take_off((shard, Work::Due(Due::Answer(id))))?;
                Some((flight, id, sent, awaited))
            });
            let firm = firm(Arc::clone(&replica));
            for (flight, id, sent, awaited) in starts {
                self.start(
                    (Arc::clone(&replica), flight),
                    (space, id),
                    (sent, awaited),
                    (&destinations, firm.clone()),
                );
            }
        }
    }

    /// Starts sending each request the apps of the BFT shards of
    /// `committees` await an answer to, carrying each message they sent to
    /// another shard, and running each handler that lies on several, if it
    /// is this node's turn to and it is not at it yet.
    fn share(&mut self, committees: &Committees) {
        let now = Deadline::of(SystemTime::now());
        let work = committees.iter().flat_map(|(shard, replica)| {
            let requests = replica.requests().into_iter();
            let requests = requests.map(|(question, request, turn)| {
                let work = Work::Web(question.clone());
                (work, turn, Asked::Web(question, request))
            });
            let letters = replica.letters().into_iter();
            let letters = letters.map(|letter| {
                let due = Work::Due(Due::Answer(letter.id()));
                (due, letter.turn(), Asked::App(letter))
            });
            let handlers = replica.handlers().into_iter().map(|handler| {
                let (due, turn) = (Work::Due(handler.due()), handler.turn());
                (due, turn, Asked::Handler(handler.into_call()))
            });
            requests
                .chain(letters)
                .chain(handlers)
                .map(move |(due, turn, asked)| (*shard, replica, due, turn, asked))
        });
        let mut awaited = BTreeSet::new();
        let mut bags = shared::Bags::default();
        for (shard, replica, due, turn, asked) in work {
            let _new = awaited.insert((shard, due.clone()));
            let has = (&mut self.late, &self.flying);
            let Some(flight) = begins(has, (shard, due), turn, now) else {
                continue;
            };
            match asked {
                Asked::Web(question, request) => {
                    let (sender, replica) = (self.sender.clone(), Arc::clone(replica));
                    let sending = shared::fetch(sender, replica, question, request);
                    flight.lasts(sending);
                }
                Asked::App(letter) => bags.add(&*self.client, replica, (letter, flight)),
                Asked::Handler(call) => {
                    let space = replica.shard().space();
                    flight.lasts(shared::run(Arc::clone(&self.client), space, call));
                }
            }
        }
        bags.send(&self.client);
        self.late
            .clear_but(&awaited, |shard| committees.contains_key(&shard));
    }

    /// Starts sending `sent`, the outcall `id` of `replica`'s shard of
    /// `space`, whose apps may call the places `allowed`, to `awaited`, once
    /// it is `firm`.
    fn start(
        &self,
        (replica, flight): (Arc<Replica>, Flight),
        (space, id): (SpaceId, OutcallId),
        (sent, awaited): (Sent, Recipient),
        (allowed, firm): (&Destinations, Shared<BoxFuture<'static, Option<Firm>>>),
    ) {
        let replied = if let Recipient::Web(request) = awaited {
            let sender = self.sender.clone();
            let allowed = Allowed::by_host(allowed.clone());
            let name = Question::of_shard(id).name(replica.shard_id());
            tokio::spawn(async move {
                let Firm = firm.await?;
                let fetched = sender.send(&name, &request, &allowed).await;
                Some((Outcalled::new(id, fetched), None))
            })
        } else if let Recipient::App(_) = awaited {
            let client = Arc::clone(&self.client);
            let call = Call::delivered(&sent);
            tokio::spawn(async move {
                let Firm = firm.await?;
                let (reply, at) = deliver(&client, space, &call?).await?;
                Some((Outcalled::replied(id, reply), at))
            })
        } else {
            // A timer whose moment came.
            tokio::spawn(async move { Some((Outcalled::fired(id), None)) })
        };
        let client = Arc::clone(&self.client);
        flight.lasts(async move {
            if let Ok(Some((outcalled, at))) = replied.await {
                // An answer that does not apply is sent again, or the
                // message delivered again and answered alike, on a later
                // look.
                let _told = hand(&client, (&replica, space), (sent, outcalled), at).await;
            }
        });
    }
}

/// No power loss takes back what a shard's apps asked for.
#[derive(Debug, Clone, Copy)]
struct Firm;

/// Waits until no power loss takes back what `replica`, its shard's leader,
/// holds once this is polled. `None` when one may, or another node leads now:
/// whoever does looks again.
fn firm(replica: Arc<Replica>) -> Shared<BoxFuture<'static, Option<Firm>>> {
    async move { replica.firm().await.ok().map(|()| Firm) }
        .boxed()
        .shared()
}

/// What a member of a BFT shard's committee does for one of its apps.
enum Asked {
    /// Sends a request to the web, which an app asked for as this.
    Web(Question, Request),
    /// Carries a message to another shard.
    App(Letter),
    /// Runs the handler of an answer or a message across shards.
    Handler(Call),
}

/// What this node does for the apps of a shard.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Work {
    /// Gets the answer to this of the web, as one of several members.
    Web(Question),
    /// Has a handler take what is due.
    Due(Due),
}

/// The outcalls this node is sending, by shard.
#[derive(Debug, Clone, Default)]
struct Flying(Arc<Mutex<BTreeSet<(ShardId, Work)>>>);

impl Flying {
    /// Marks the work `flown` for a shard as in flight until the [`Flight`] is
    /// dropped: `None` when it is already.
    fn take_off(&self, flown: (ShardId, Work)) -> Option<Flight> {
        let mut flying = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        flying.insert(flown.clone()).then(|| Flight {
            flying: self.clone(),
            flown,
        })
    }
}

/// An outcall in flight, until this is dropped.
#[derive(Debug)]
struct Flight {
    flying: Flying,
    flown: (ShardId, Work),
}

impl Flight {
    /// Does `sending`, and lasts as long.
    fn lasts(self, sending: impl Future<Output = ()> + Send + 'static) {
        drop(tokio::spawn(async move {
            sending.await;
            drop(self);
        }));
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        let flying = &self.flying.0;
        let mut flying = flying.lock().unwrap_or_else(PoisonError::into_inner);
        let _flew = flying.remove(&self.flown);
    }
}

/// Marks `asked` as in flight if a member whose turn is `turn` sends it at
/// `now`: `None` when it does not, or is sending it already.
fn begins(
    (late, flying): (&mut shared::Late, &Flying),
    asked: (ShardId, Work),
    turn: Turn,
    now: Deadline,
) -> Option<Flight> {
    let sends = late.sends(asked.clone(), turn, now);
    sends.then(|| flying.take_off(asked)).flatten()
}

/// What came of handing an answer to its handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Handed {
    /// The handler ran, now or before: the outcall is awaited no more.
    Over,
    /// The handler is to be handed the answer again, if the outcall is still
    /// awaited.
    Again,
    /// The handler lies on other shards than the one that awaits the answer.
    Across,
    /// It cannot run: the app is not installed, say, or may not touch those
    /// keys.
    Refused,
}

impl Handed {
    /// What an attempt that ended in `abort` came to.
    const fn of(abort: &Abort) -> Self {
        if matches!(abort, Abort::Ungraphed) {
            Self::Across
        } else if matches!(abort, Abort::Unawaited) {
            Self::Over
        } else if matches!(
            abort,
            Abort::Held { .. }
                | Abort::Locked { .. }
                | Abort::Crowded
                | Abort::Starting
                | Abort::Undrawn
                | Abort::Skewed(_)
                | Abort::Early
        ) {
            Self::Again
        } else {
            Self::Refused
        }
    }

    /// What is so of the outcall, unless its handler never runs and the
    /// shard is to await it no more.
    const fn told(self) -> Option<Told> {
        match self {
            Self::Over => Some(Told::Settled),
            Self::Again | Self::Across => Some(Told::Later),
            Self::Refused => None,
        }
    }
}

/// Hands `outcalled` to the handler `sent`, asked for by an app of
/// `replica`'s shard of `space`, names, once `at` passed on the shard's
/// clock; or drops it, when that cannot run or it names none. It tells whether the shard
/// awaits the outcall no more.
async fn hand(
    client: &Client<Near, Wall>,
    of: (&Replica, SpaceId),
    (sent, outcalled): (Sent, Outcalled),
    at: Option<Deadline>,
) -> Told {
    if sent.outcall().is_followed() {
        let handler = Call::answering(&outcalled, &sent);
        if let Some(told) = handle(client, of, &handler, at).await.told() {
            return told;
        }
    }
    let (replica, _) = of;
    let dropped = replica.propose_after(Command::Outcalled(outcalled), at);
    dropped
        .await
        .map_or(Told::Later, |outcome| dropping(&outcome))
}

/// What came of having a shard await an outcall no more.
const fn dropping(outcome: &Outcome) -> Told {
    match outcome {
        Outcome::Aborted(Abort::Unawaited) => Told::Settled,
        Outcome::Aborted(_) => Told::Later,
        Outcome::Committed(_)
        | Outcome::Prepared { .. }
        | Outcome::Decided(_)
        | Outcome::Ran { .. }
        | Outcome::Called { .. }
        | Outcome::Graphed { .. }
        | Outcome::Pledged { .. }
        | _ => Told::Settled,
    }
}

/// Runs `handler`, the call that hands an answer to what an app of
/// `replica`'s shard of `space` asked for, once: on that shard, after
/// `at` on the clock of the one that answered, or through `client` across
/// the shards it needs.
async fn handle(
    client: &Client<Near, Wall>,
    (replica, space): (&Replica, SpaceId),
    handler: &Call,
    at: Option<Deadline>,
) -> Handed {
    let fits = replica.read_local(|state| handler.fits(state.shard().keys()));
    // While keys are held for calls that await an answer, this waits for those
    // as any other call does.
    let watches = replica.watches();
    let flight = watches.and_then(|watches| watches.holds().fly_unheld());
    let handed = if let Some(flight) = flight.filter(|_| fits) {
        let handed = replica.propose_after(Command::Call(handler.clone()), at);
        let handed = handed.await;
        drop(flight);
        match handed {
            Ok(Outcome::Aborted(abort)) => Handed::of(&abort),
            Ok(_) => Handed::Over,
            Err(_) => Handed::Again,
        }
    } else {
        Handed::Across
    };
    if handed != Handed::Across {
        return handed;
    }
    let _learned = client.learn().await;
    ran_across(&Direct::new(client).run_call(space, handler).await)
}

/// What a handler that `ran` across shards came to.
const fn ran_across(ran: &Result<Interpreted, Error>) -> Handed {
    match ran {
        // It reaches for more than an app may across them.
        Err(Error::Refused(Abort::Ungraphed) | Error::Failed(_)) => Handed::Refused,
        Err(Error::Refused(abort)) => Handed::of(abort),
        Ok(_) => Handed::Over,
        Err(_) => Handed::Again,
    }
}

/// Delivers a message that a shard of `space` keeps through `client`,
/// by making `call`: what it came to, and what the clock of the shard that took it showed, or
/// `None` when it is to be delivered again.
async fn deliver(
    client: &Client<Near, Wall>,
    space: SpaceId,
    call: &Call,
) -> Option<(Replied, Option<Deadline>)> {
    // A client that learned nothing new routes as it knew.
    let _learned = client.learn().await;
    let ran = Direct::new(client).run_seen(space, call).await;
    let at = ran.as_ref().ok().map(|(_, at)| *at);
    Some((replied(ran.map(|(reply, _)| reply))?, at))
}

/// What a delivery of a message that `ran` came to tells its sender, or
/// `None` when it is to be delivered again: what the procedure replied,
/// [`Unanswered::Expired`] when it came too late, [`Unanswered::Unknown`]
/// when so late that the receiving shard forgot whether it took it, and
/// [`Unanswered::Refused`] when the app would not take it, or it could not
/// run across the shards its keys lie on.
fn replied(ran: Result<Interpreted, Error>) -> Option<Replied> {
    match ran {
        Ok(reply) => Some(Ok(reply)),
        Err(Error::Refused(abort)) => Unanswered::of_delivery(&abort).map(Err),
        Err(Error::Failed(_)) => Some(Err(Unanswered::Refused)),
        Err(_) => None,
    }
}

/// The replicas of the shards whose outcalls this node sends.
fn led(inbox: &Inbox) -> Vec<Arc<Replica>> {
    let replicas = inbox.replicas().into_iter().filter(|replica| {
        let duty = replica.is_initialized().then(|| replica.duty());
        sends(replica.shard_id(), duty)
    });
    replicas.collect()
}

/// Whether a replica of `shard` whose duty is `duty`, `None` until the
/// replica holds a state, sends its shard's outcalls: when it leads a
/// shard that is not the meta shard, which runs no apps.
fn sends(shard: ShardId, duty: Option<Duty>) -> bool {
    shard != ShardId::META && duty == Some(Duty::Mine)
}

mod mails;
pub mod rounds;
mod shared;
mod wake;

#[cfg(test)]
mod tests {
    use oleaph_consensus::Duty;
    use oleaph_shard::ShardId;

    use oleaph_storage::{OutcallId, Version};

    use oleaph_client::Error;
    use oleaph_storage::{Abort, Interpreted, Unanswered};

    use super::{
        Deadline, Due, Flying, Handed, NodeError, Outcome, Told, Turn, Work, begins, dropping,
        ran_across, replied, sends, shared,
    };

    #[test]
    fn a_member_sends_a_request_on_its_turn_once_at_a_time() {
        let mut late = shared::Late::default();
        let flying = Flying::default();
        let asked = (
            ShardId::new(1),
            Work::Due(Due::Answer(OutcallId::new(Version::new(2), 0))),
        );
        let now = Deadline::from_millis(10);
        let mut starts = |turn| begins((&mut late, &flying), asked.clone(), turn, now);
        assert!(starts(Turn::Later).is_none(), "others go first");
        let flight = starts(Turn::Now);
        assert!(flight.is_some(), "not in flight before");
        assert!(starts(Turn::Now).is_none(), "in flight");
    }

    #[test]
    fn an_answer_is_dropped_only_when_its_handler_never_runs() {
        assert_eq!(Handed::of(&Abort::Ungraphed), Handed::Across);
        for again in [
            Abort::Crowded,
            Abort::Starting,
            Abort::Undrawn,
            Abort::Early,
        ] {
            assert_eq!(Handed::of(&again), Handed::Again, "{again:?}");
        }
        assert_eq!(Handed::of(&Abort::Unawaited), Handed::Over);
        assert_eq!(Handed::of(&Abort::Uninstalled), Handed::Refused);
        let reply = Interpreted::Replied(Vec::new());
        assert_eq!(ran_across(&Ok(reply)), Handed::Over);
        for (error, came) in [
            (Error::Contended, Handed::Again),
            (Error::Refused(Abort::Unawaited), Handed::Over),
            (Error::Refused(Abort::Ungraphed), Handed::Refused),
            (Error::Refused(Abort::Ungranted), Handed::Refused),
            (Error::Failed("too large".to_owned()), Handed::Refused),
        ] {
            assert_eq!(ran_across(&Err(error)), came);
        }
        assert_eq!(Handed::Refused.told(), None);
        assert_eq!(Handed::Over.told(), Some(Told::Settled));
        assert_eq!(Handed::Again.told(), Some(Told::Later));
    }

    #[test]
    fn a_dropped_outcall_is_settled_once_its_shard_awaits_it_no_more() {
        let done = Outcome::Committed(Version::new(2));
        assert_eq!(dropping(&done), Told::Settled);
        let before = Outcome::Aborted(Abort::Unawaited);
        assert_eq!(dropping(&before), Told::Settled);
        assert_eq!(dropping(&Outcome::Aborted(Abort::Early)), Told::Later);
    }

    #[test]
    fn a_delivery_tells_its_sender_what_it_came_to_or_is_made_again() {
        let reply = Interpreted::Replied(b"ok".to_vec());
        assert_eq!(replied(Ok(reply.clone())), Some(Ok(reply)));
        assert_eq!(
            replied(Err(Error::Refused(Abort::Expired))),
            Some(Err(Unanswered::Expired))
        );
        assert_eq!(
            replied(Err(Error::Refused(Abort::Unrecalled))),
            Some(Err(Unanswered::Unknown))
        );
        for refused in [
            Error::Refused(Abort::Uninstalled),
            Error::Refused(Abort::Ungranted),
            Error::Refused(Abort::Undeclared(b"k".to_vec())),
            Error::Refused(Abort::Guarded),
            Error::Refused(Abort::Unscripted),
            Error::Failed("on two shards".to_owned()),
        ] {
            assert_eq!(replied(Err(refused)), Some(Err(Unanswered::Refused)));
        }
        for again in [
            Error::Contended,
            Error::Uncertain,
            Error::Refused(Abort::Unawaited),
        ] {
            assert_eq!(replied(Err(again)), None);
        }
    }

    #[test]
    fn only_the_leader_of_a_shard_that_runs_apps_sends() {
        let shard = ShardId::new(3);
        assert!(sends(shard, Some(Duty::Mine)));
        assert!(!sends(shard, Some(Duty::Others)), "a follower");
        assert!(!sends(shard, None), "a replica with no state yet");
        assert!(!sends(ShardId::META, Some(Duty::Mine)), "the meta shard");
    }

    #[test]
    fn an_outcall_in_flight_is_not_sent_again_until_it_lands() {
        let flying = Flying::default();
        let shard = ShardId::new(3);
        let work = |of| {
            let id = OutcallId::new(Version::new(5), 0);
            (of, Work::Due(Due::Answer(id)))
        };
        let first = flying.take_off(work(shard));
        assert!(first.is_some(), "first");
        assert!(flying.take_off(work(shard)).is_none(), "already flying");
        let other = flying.take_off(work(ShardId::new(4)));
        assert!(other.is_some(), "another shard's");
        drop(first);
        assert!(flying.take_off(work(shard)).is_some(), "landed");
    }

    #[test]
    fn a_file_of_models_that_does_not_read_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let lists = dir.path().join("lists");
        assert!(matches!(super::sender(Some(&lists)), Err(NodeError::Io(_))));
        std::fs::write(&lists, "tiny http://10.0.0.5:8000/v1\n").unwrap();
        let shown = format!("{:?}", super::sender(Some(&lists)).unwrap());
        assert!(shown.contains("tiny"), "{shown}");
        std::fs::write(&lists, "tiny").unwrap();
        let why = super::sender(Some(&lists)).unwrap_err().to_string();
        let line = "lists: line 1 is not `<name> <url>` or `<name> <url> <key>`";
        assert!(why.ends_with(line), "{why}");
    }
}
