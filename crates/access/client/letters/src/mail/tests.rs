use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::{join, join_all};
use futures_util::stream;
use oleaph_client::{Mismatch, Reach as _, Reply, Request, Signer, Time};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::{KeyPurpose, NodeSecret, Principal};
use oleaph_storage::Deadline;
use parking_lot::Mutex;

use super::{Carrier, Coming, Mail};
use crate::{Bag, Carried, Desk, Opened, Refused};

const NOW: Deadline = Deadline::from_millis(1_800_000_000_000);

#[derive(Debug, Clone, Copy)]
struct Noon;

impl Time for Noon {
    fn now(&self) -> Deadline {
        NOW
    }

    async fn pause(&self, _length: Duration) {}

    async fn within<F>(&self, _limit: Duration, future: F) -> Option<F::Output>
    where
        F: Future + Send,
        F::Output: Send,
    {
        Some(future.await)
    }
}

/// What a node in between does with a letter that is opened.
type Passes = fn(&Desk, &Opened) -> Carried;

/// Passes letters on to members that hold the seeds 2 to 5.
#[derive(Debug)]
struct Between {
    passes: Passes,
    /// How many letters were in each bag.
    bags: Mutex<Vec<usize>>,
}

fn secret(seed: u8) -> NodeSecret {
    NodeSecret::from_seed([seed; 32])
}

fn peer(seed: u8) -> Peer {
    let key = secret(seed).transport_key();
    Peer::new("127.0.0.1:1".parse().unwrap(), key)
}

impl Carrier for Between {
    fn carry(&self, bag: Vec<u8>) -> Coming {
        let bag = Bag::decode(&bag).unwrap();
        let letters: Vec<_> = bag.deliveries().collect();
        self.bags.lock().push(letters.len());
        let carried = letters.into_iter().map(|letter| {
            let to = (2..6).find(|seed| Principal::of(peer(*seed).key().key()) == *letter.to());
            let carried = to.map_or(Carried::Unknown, |to| {
                let desk = Desk::new(&secret(to));
                (self.passes)(&desk, &desk.open(&letter.letter(), NOW).unwrap())
            });
            Ok(carried.encode(letter.place()))
        });
        // As the last may answer first.
        let carried: Vec<io::Result<_>> = carried.rev().collect();
        Box::pin(stream::iter(carried))
    }
}

fn mail(passes: Passes) -> (Mail<Noon>, Arc<Between>) {
    let between = Arc::new(Between {
        passes,
        bags: Mutex::default(),
    });
    let client = secret(1);
    let signer = Signer::key(client.signing_key(KeyPurpose::Caller));
    let carrier: Arc<dyn Carrier> = Arc::<Between>::clone(&between);
    (
        Mail::new(&client, &signer, (carrier, Noon)).unwrap(),
        between,
    )
}

fn replies(desk: &Desk, letter: &Opened) -> Carried {
    Carried::Answered(desk.reply(letter, &Reply::NoReplica.encode().unwrap()))
}

async fn asked(mail: &Mail<Noon>, seed: u8) -> io::Result<Reply> {
    mail.reach(NodeId::new(1), &peer(seed), &Request::Map).await
}

/// What `future` comes to: fails once it waits for what never comes, as its clock
/// only goes on while nothing else does.
fn run<T>(future: impl Future<Output = T>) -> T {
    let mut runtime = tokio::runtime::Builder::new_current_thread();
    let runtime = runtime.enable_time().start_paused(true).build().unwrap();
    let patience = Duration::from_secs(60);
    let ended = runtime.block_on(async { tokio::time::timeout(patience, future).await });
    ended.expect("nothing is left to wait for")
}

#[test]
fn what_is_asked_at_one_moment_goes_in_one_bag() {
    let (mail, between) = mail(replies);
    let answers = run(join_all((2..6).map(|seed| asked(&mail, seed))));
    assert!(
        answers
            .iter()
            .all(|answer| matches!(answer, Ok(Reply::NoReplica)))
    );
    assert!(matches!(run(asked(&mail, 2)), Ok(Reply::NoReplica)));
    assert_eq!(*between.bags.lock(), [4, 1]);
}

//= docs/bft.md#over-https
//# The node in between can change neither what is asked nor what is answered.
#[test]
fn a_node_in_between_changes_nothing_that_is_believed() {
    let forged = |_: &Desk, letter: &Opened| replies(&Desk::new(&secret(9)), letter);
    let changed = |desk: &Desk, letter: &Opened| {
        let Carried::Answered(mut answer) = replies(desk, letter) else {
            return Carried::Lost;
        };
        *answer.last_mut().unwrap() ^= 1;
        Carried::Answered(answer)
    };
    let all: [Passes; 4] = [
        forged,
        changed,
        |_, _| Carried::Lost,
        |_, _| Carried::Unknown,
    ];
    for passes in all {
        let (mail, _) = mail(passes);
        let error = run(asked(&mail, 2)).unwrap_err();
        // It may have been delivered, whatever the node says.
        assert_eq!(error.kind(), io::ErrorKind::Other, "{error}");
        assert_eq!(Mismatch::of(&error), None);
    }
}

#[test]
fn an_answer_goes_to_who_asked_for_it() {
    let (mail, _) = mail(|desk, letter| match letter.asked() {
        Ok(Request::Map) => replies(desk, letter),
        _ => Carried::Lost,
    });
    let other = Request::Shard(oleaph_shard::ShardId::new(1), oleaph_client::Call::Reshaped);
    let other = async { mail.reach(NodeId::new(1), &peer(2), &other).await };
    let (map, other) = run(join(asked(&mail, 2), other));
    assert!(map.is_ok() && other.is_err());
}

#[test]
fn a_client_says_whom_it_speaks_for_once_a_member_wants_to_know() {
    let (mail, between) = mail(|desk, letter| {
        if letter.chain().is_some() {
            replies(desk, letter)
        } else {
            Carried::Answered(desk.refuse(letter, Refused::Unintroduced))
        }
    });
    assert!(run(asked(&mail, 2)).is_ok());
    assert_eq!(*between.bags.lock(), [1, 1], "asked again");
    assert!(run(asked(&mail, 3)).is_ok());
    assert_eq!(*between.bags.lock(), [1, 1, 1], "said at once");
}

#[test]
fn what_keeps_the_two_from_talking_is_told() {
    let (mail, _) = mail(|desk, letter| Carried::Answered(desk.refuse(letter, Refused::Stranger)));
    let error = run(asked(&mail, 2)).unwrap_err();
    assert_eq!(Mismatch::of(&error), Some(Mismatch::Stranger));
}
