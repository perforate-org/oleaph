//! Sending the requests of a BFT shard's apps, and carrying their
//! messages to other shards, as one of its members.
//!
//! The app is handed what one member more than may be faulty was answered
//! alike, so that many send each request at first, and each gives what
//! came back to the shard, signed. The others hold back, and send it only
//! once those answered and did not agree, or [`HOLDS`] passed. All send the
//! same `Idempotency-Key`, so that a server that heeds it does what is
//! asked once.
//!
//! An answer says when it was made and by which server in its headers, so
//! that no two are quite alike: a member gives its status, its body and
//! its `content-type` alone.
//!
//! A message is carried by one member first, as its shards take it on
//! proof, whoever brings it; the others hold back, each [`STEP`] longer than
//! the one before it, for no longer than [`HOLDS`]. The ones that go to one
//! shard go there in one [`Bag`], as a proof is mostly the word of its shard's
//! committee, whatever number of messages it shows. So is a
//! handler whose keys lie on several shards: they take no answer or message
//! for it but the one its shard keeps.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use oleaph_bft::{Letter, Question, Turn};
use oleaph_client::{Client, Direct, Error, Shards};
use oleaph_consensus::Replicated as _;
use oleaph_http::{Allowed, Sender};
use oleaph_net::{BftReplica, Near, Wall};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{Addressee, Call, Deadline, Interpreted, Request, Response, Unanswered};

use super::{Flight, Work};

/// How long a member that is not among the first to send a request waits
/// for those that are.
const HOLDS: Duration = Duration::from_secs(3);

/// How much longer each member waits than the one before it with what one
/// member does alone.
const STEP: Duration = Duration::from_secs(1);

/// How long a member waits before it carries a message again that did not
/// get there and back.
const AGAIN: Duration = Duration::from_millis(500);

/// How long a member waits before it runs a handler again that could not run.
const RARELY: Duration = Duration::from_secs(15);

/// Since when this node holds back each request it is not the first to
/// send.
#[derive(Debug, Default)]
pub(super) struct Late(BTreeMap<(ShardId, Work), Deadline>);

impl Late {
    /// Whether to send the request `asked` at `now`, on this `turn`.
    pub(super) fn sends(&mut self, asked: (ShardId, Work), turn: Turn, now: Deadline) -> bool {
        let Some(holds) = holds(turn) else {
            return true;
        };
        let since = *self.0.entry(asked).or_insert(now);
        now >= since.after(holds)
    }

    /// Forgets the requests of the shards `looked` at that are none of
    /// `awaited`.
    pub(super) fn clear_but(
        &mut self,
        awaited: &BTreeSet<(ShardId, Work)>,
        looked: impl Fn(ShardId) -> bool,
    ) {
        self.0
            .retain(|asked, _| awaited.contains(asked) || !looked(asked.0));
    }
}

/// How long a member whose turn is `turn` holds back, if it does.
fn holds(turn: Turn) -> Option<Duration> {
    match turn {
        Turn::Now => None,
        Turn::After(before) => {
            let before = u32::try_from(before.get()).unwrap_or(u32::MAX);
            Some(STEP.saturating_mul(before).min(HOLDS))
        }
        Turn::Later | _ => Some(HOLDS),
    }
}

/// Sends the `request` of `question` with `sender`, and gives `replica`'s shard
/// what came back.
pub(super) async fn fetch(
    sender: Sender,
    replica: Arc<BftReplica>,
    question: Question,
    request: Request,
) {
    let places = replica.destinations(&question);
    let allowed = match question.tenant() {
        Some(_) => Allowed::by_guest(places),
        None => Allowed::by_host(places),
    };
    let name = question.name(replica.shard().id());
    let fetched = match request.addressee() {
        // No two members need get the same of a model that they ask so.
        Addressee::Model => Err(Unanswered::Forbidden),
        Addressee::Web | _ => sender.send(&name, &request, &allowed).await,
    };
    // An answer the shard did not take is fetched again on a later look, if
    // the app awaits it still.
    drop(replica.answer(&question, fetched.map(plain)).await);
}

/// The messages of the BFT shards here that are to go now, by the shard they
/// come from and the one that holds their keys.
#[derive(Debug, Default)]
pub(super) struct Bags(BTreeMap<(ShardId, Option<ShardId>), (Arc<BftReplica>, Bag)>);

/// Messages of one shard to carry to another together.
type Bag = Vec<Carrying>;

/// A message on its way, with its flight.
type Carrying = (Letter, Flight);

impl Bags {
    /// Adds `letter`, which an app of `replica`'s shard sent, to those for the
    /// shard that holds its keys as far as `shards` know.
    pub(super) fn add(
        &mut self,
        shards: &impl Shards,
        replica: &Arc<BftReplica>,
        letter: (Letter, Flight),
    ) {
        let from = replica.shard();
        let to = shards.locate(from.space(), letter.0.home());
        let new = || (Arc::clone(replica), Bag::new());
        let (_, bag) = self.0.entry((from.id(), to)).or_insert_with(new);
        bag.push(letter);
    }

    /// Starts carrying each bag with `client`, no more than one proof shows
    /// at a time.
    pub(super) fn send(self, client: &Arc<Client<Near, Wall>>) {
        for (replica, mut bag) in self.0.into_values() {
            while !bag.is_empty() {
                let rest = bag.split_off(bag.len().min(Letter::MOST));
                let (client, replica) = (Arc::clone(client), Arc::clone(&replica));
                drop(tokio::spawn(carry(client, replica, bag)));
                bag = rest;
            }
        }
    }
}

/// Carries the messages of `bag`, which apps of `replica`'s shard sent, to
/// the shard of their keys with `client`, and what they came to there back.
/// Each lands once it did, and the others go again together. When none of
/// them got there and back, they are carried again on a later look.
async fn carry(client: Arc<Client<Near, Wall>>, replica: Arc<BftReplica>, bag: Bag) {
    let (by, from) = (&*client, &*replica);
    if let Trip::Vain(left) = empty(bag, |bag| trip(by, from, bag)).await {
        tokio::time::sleep(AGAIN).await;
        drop(left);
    }
}

/// What a trip with a bag of messages came to.
#[derive(Debug, PartialEq, Eq)]
enum Trip<T> {
    /// Too few members vouch yet for the height they were sent at.
    Early,
    /// None of these got there and back.
    Vain(Vec<T>),
    /// All but these got there and back, and one at least.
    Made(Vec<T>),
}

/// Goes on `trip` after trip, first with `bag` and then with what the last
/// left, until nothing is left or one was not made: what the last came to.
async fn empty<T, F>(bag: Vec<T>, mut trip: impl FnMut(Vec<T>) -> F) -> Trip<T>
where
    F: Future<Output = Trip<T>>,
{
    let mut last = trip(bag).await;
    while let Trip::Made(left) = last {
        if left.is_empty() {
            return Trip::Made(left);
        }
        last = trip(left).await;
    }
    last
}

/// Carries the messages of `bag` once, as [`carry`] says.
async fn trip(client: &Client<Near, Wall>, replica: &BftReplica, mut bag: Bag) -> Trip<Carrying> {
    let Some((first, _)) = bag.first() else {
        return Trip::Vain(bag);
    };
    let (space, home) = (replica.shard().space(), first.home().to_vec());
    let Some((vouched, proof)) = replica.sent(bag.iter().map(|(each, _)| each.id()).collect())
    else {
        return Trip::Early;
    };
    // So it is with the others: they land here.
    bag.retain(|(letter, _)| vouched.contains(&letter.id()));
    let ids = bag.iter().map(|(letter, _)| letter.message()).collect();
    let Some(came) = client.deliver((space, &home), &ids, proof).await else {
        return Trip::Vain(bag);
    };
    let shown = came.clone();
    if replica.hand(ids, came).await.is_err() {
        return Trip::Vain(bag);
    }
    let landed: Bag = bag
        .extract_if(.., |(letter, _)| shown.claims_taken(letter.message()))
        .collect();
    if landed.is_empty() {
        return Trip::Vain(bag);
    }
    Trip::Made(bag)
}

/// Runs `handler`, which an app of a shard of `space` has take an answer or
/// a message, across the shards its keys lie on with `client`. One that did not run is
/// run again on a later look, while the shard owes it that.
pub(super) async fn run(client: Arc<Client<Near, Wall>>, space: SpaceId, handler: Call) {
    let _learned = client.learn().await;
    let ran = Direct::new(&*client).run_call(space, &handler).await;
    tokio::time::sleep(pause(&ran)).await;
}

/// How long a member waits before it runs a handler that `ran` so again.
const fn pause(ran: &Result<Interpreted, Error>) -> Duration {
    match ran {
        // It ran, which this member's own replica may apply only next.
        Ok(_) | Err(Error::Contended) => AGAIN,
        // It is unlikely to run soon, if ever.
        Err(_) => RARELY,
    }
}

/// `response` with none of its headers but `content-type`.
fn plain(response: Response) -> Response {
    let (status, mut headers, body) = response.into_parts();
    headers.retain(|(name, _)| name.eq_ignore_ascii_case("content-type"));
    Response::new(status, headers, body)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::future::ready;
    use std::num::NonZeroUsize;

    use oleaph_bft::{Due, Turn};
    use oleaph_shard::ShardId;
    use oleaph_storage::{Deadline, OutcallId, Response, Version};

    use oleaph_client::Error;
    use oleaph_storage::{Abort, Interpreted};

    use super::{AGAIN, HOLDS, Late, RARELY, STEP, Trip, Work, empty, holds, pause, plain};

    #[tokio::test]
    async fn a_bag_goes_again_with_what_did_not_get_there() {
        let mut carried = Vec::new();
        let two = |bag: Vec<u8>| {
            let left = bag.get(2..).unwrap_or_default().to_vec();
            carried.push(bag);
            ready(Trip::Made(left))
        };
        assert_eq!(empty(vec![1, 2, 3], two).await, Trip::Made(Vec::new()));
        assert_eq!(carried, [vec![1, 2, 3], vec![3]]);
    }

    #[tokio::test]
    async fn a_bag_that_was_not_carried_does_not_go_again_at_once() {
        let vain = |bag| ready(Trip::Vain(bag));
        assert_eq!(empty(vec![1, 2], vain).await, Trip::Vain(vec![1, 2]));
        let early = |_: Vec<u8>| ready(Trip::Early);
        assert_eq!(empty(vec![1, 2], early).await, Trip::Early);
    }

    #[test]
    fn a_handler_that_met_another_call_runs_again_soon() {
        assert_eq!(pause(&Ok(Interpreted::Replied(Vec::new()))), AGAIN);
        assert_eq!(pause(&Err(Error::Contended)), AGAIN);
        let refused = Error::Refused(Abort::Uninstalled);
        assert_eq!(pause(&Err(refused)), RARELY);
    }

    //= docs/apps.md#take-the-answer-in-another-call
    //# Only the status, the body and `content-type` are compared
    #[test]
    fn a_plain_response_keeps_the_kind_of_its_body_and_no_other_header() {
        let header = |name: &str| (name.into(), b"v".to_vec());
        let headers = vec![header("date"), header("Content-Type"), header("x-id")];
        let response = plain(Response::new(200, headers, b"body".to_vec()));
        let kept = vec![header("Content-Type")];
        assert_eq!(response, Response::new(200, kept, b"body".to_vec()));
    }

    #[test]
    fn a_member_not_among_the_first_holds_back_a_while() {
        let mut late = Late::default();
        let start = Deadline::from_millis(10);
        let asked = |shard| {
            (
                ShardId::new(shard),
                Work::Due(Due::Answer(OutcallId::new(Version::new(2), 0))),
            )
        };
        assert!(late.sends(asked(1), Turn::Now, start), "among the first");
        assert!(!late.sends(asked(1), Turn::Later, start));
        let held = start.after(HOLDS);
        let sooner = held.before();
        assert!(!late.sends(asked(1), Turn::Later, sooner));
        assert!(
            !late.sends(asked(2), Turn::Later, held),
            "another since then"
        );
        assert!(late.sends(asked(1), Turn::Later, held));
        late.clear_but(&BTreeSet::from([asked(2)]), |_| true);
        assert!(!late.sends(asked(1), Turn::Later, held), "forgotten");
        let twice = held.after(HOLDS);
        assert!(late.sends(asked(2), Turn::Later, twice), "kept");
        late.clear_but(&BTreeSet::new(), |shard| shard == ShardId::new(1));
        assert!(late.sends(asked(2), Turn::Later, twice), "not looked at");
    }

    #[test]
    fn those_who_would_do_it_alone_go_one_after_another() {
        let after = |before| Turn::After(NonZeroUsize::new(before).expect("some"));
        assert_eq!(holds(Turn::Now), None);
        assert_eq!(holds(after(1)), Some(STEP));
        assert_eq!(holds(after(2)), Some(STEP * 2));
        assert_eq!(holds(after(9)), Some(HOLDS), "no longer than the rest");
        assert_eq!(holds(Turn::Later), Some(HOLDS));
    }
}
