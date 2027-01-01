//! Answers to the letters of clients that open no connection to this node:
//! another passes them on, and nobody takes its word for anything
//! ([`oleaph_letters`]).
//!
//! Who wrote one is known by its key as whoever opens a connection is. They ask
//! the shards of the node's committees alone: whoever passes a letter on may do
//! so twice, which does nothing there, as what changes such a shard is signed
//! for once.

use std::sync::Arc;
use std::time::SystemTime;

use oleaph_client::{Reply, Request};
use oleaph_letters::{Desk, Opened, Refused};
use oleaph_storage::Deadline;

use crate::bft::Replicas;
use crate::bft::guests::Guests;
use crate::roster::{Caller, Roster};

/// What answers them.
#[derive(Debug)]
pub(crate) struct Letterbox {
    desk: Desk,
    roster: Arc<Roster>,
    committees: Replicas,
    /// How the node takes guests, if it does.
    guests: Option<Arc<Guests>>,
}

impl Letterbox {
    /// That of the node whose letters `desk` opens, from those that `roster`
    /// trusts, to `committees`.
    pub(crate) fn new(
        (desk, roster): (Desk, Arc<Roster>),
        committees: Replicas,
        guests: Option<Arc<Guests>>,
    ) -> Self {
        Self {
            desk,
            roster,
            committees,
            guests,
        }
    }

    /// The answer to `letter`: nothing to what is none, or takes too much.
    pub(crate) async fn answer(&self, letter: &[u8]) -> Vec<u8> {
        let opened = match self.desk.open(letter, Deadline::of(SystemTime::now())) {
            Ok(opened) => opened,
            Err(answer) => return answer,
        };
        let refuse = |refused| self.desk.refuse(&opened, refused);
        let reply = match (self.roster.identify(opened.key()), &self.guests) {
            (Some(Caller::Node(_) | Caller::Member(_) | Caller::Client), _) => {
                self.reply(&opened).await.encode().ok()
            }
            (Some(Caller::Guest), Some(guests)) => {
                let Some(chain) = opened.chain() else {
                    return refuse(Refused::Unintroduced);
                };
                match guests.writes(opened.key().clone(), chain) {
                    Some(guest) => {
                        let committees = self.committees.clone();
                        guest.written(opened.request(), committees).await
                    }
                    None => None,
                }
            }
            (Some(Caller::Guest), None) | (None, _) => return refuse(Refused::Stranger),
        };
        reply.map_or_else(Vec::new, |reply| self.desk.reply(&opened, &reply))
    }

    /// The reply to `letter`, from someone that the node knows.
    async fn reply(&self, letter: &Opened) -> Reply {
        match letter.asked() {
            Ok(Request::Shard(shard, call)) => {
                let reply = self.committees.answer(shard, call).await;
                reply.unwrap_or(Reply::NoReplica)
            }
            Ok(_) => Reply::Failed("a letter asks the shards of committees alone".to_owned()),
            Err(error) => Reply::Failed(format!("the request does not decode: {error}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io;
    use std::num::NonZeroU32;
    use std::sync::Arc;

    use futures_util::stream::FuturesOrdered;
    use oleaph_client::{Call, Mismatch, Reach as _, Reply, Request, Signer};
    use oleaph_consensus::{NodeId, Peer};
    use oleaph_crypto::{KeyPurpose, NodeSecret};
    use oleaph_letters::{Bag, Carried, Carrier, Coming, Delivery, Desk, Mail};
    use oleaph_raft::{Member, Settings};
    use oleaph_shard::ShardId;

    use super::Letterbox;
    use crate::bft::Replicas;
    use crate::bft::guests::Guests;
    use crate::roster::{Roster, Strangers};
    use crate::{Endpoint, Store, Wall};

    fn secret(seed: u8) -> NodeSecret {
        NodeSecret::from_seed([seed; 32])
    }

    /// The node, which knows one client.
    const NODE: u8 = 1;
    const CLIENT: u8 = 2;

    fn letterbox(guests: Option<Guests>) -> Letterbox {
        let node = Member::new(NodeId::new(1), secret(NODE));
        let loopback = "127.0.0.1:0".parse().unwrap();
        let endpoint = Endpoint::bind(loopback, node.secret(), BTreeMap::new()).unwrap();
        let located = node.at(endpoint.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::default();
        let store = Store::open(located, dir.path(), settings, endpoint.transport()).unwrap();
        let strangers = match guests {
            Some(_) => Strangers::Guests,
            None => Strangers::TurnedAway,
        };
        let client = secret(CLIENT).public_key(KeyPurpose::Transport);
        let known = (vec![client], strangers);
        let roster = Roster::new(BTreeMap::new(), store.inbox().memberships(), None, known);
        Letterbox::new(
            (Desk::new(&secret(NODE)), Arc::new(roster)),
            Replicas::default(),
            guests.map(Arc::new),
        )
    }

    /// Puts letters right into the letterbox.
    #[derive(Debug)]
    struct Dropped(Arc<Letterbox>);

    impl Carrier for Dropped {
        fn carry(&self, bag: Vec<u8>) -> Coming {
            let letterbox = Arc::clone(&self.0);
            let bag = Bag::decode(&bag).unwrap();
            let answers: FuturesOrdered<_> = bag
                .deliveries()
                .map(|letter| answered(Arc::clone(&letterbox), letter))
                .collect();
            Box::pin(answers)
        }
    }

    async fn answered(letterbox: Arc<Letterbox>, letter: Delivery) -> io::Result<Vec<u8>> {
        let answer = letterbox.answer(&letter.letter()).await;
        Ok(Carried::Answered(answer).encode(letter.place()))
    }

    /// What `letterbox` answers to the `request` of the holder of `seed`.
    async fn told(letterbox: Letterbox, seed: u8, request: &Request) -> io::Result<Reply> {
        let signer = Signer::key(secret(seed).signing_key(KeyPurpose::Caller));
        let carrier = Arc::new(Dropped(Arc::new(letterbox)));
        let mail = Mail::new(&secret(seed), &signer, (carrier, Wall::default()))?;
        let node = Peer::new(
            ([127, 0, 0, 1], 1).into(),
            secret(NODE).public_key(KeyPurpose::Transport),
        );
        mail.reach(NodeId::new(1), &node, request).await
    }

    #[tokio::test]
    async fn a_client_asks_the_shards_of_committees_alone() {
        let shard = Request::Shard(ShardId::new(7), Call::Begin);
        let nothing_there = told(letterbox(None), CLIENT, &shard).await;
        assert_eq!(nothing_there.unwrap(), Reply::NoReplica);
        let own = told(letterbox(None), CLIENT, &Request::Map).await.unwrap();
        assert!(matches!(own, Reply::Failed(_)), "{own:?}");
    }

    #[tokio::test]
    async fn whom_the_node_does_not_know_is_turned_away_unless_it_takes_guests() {
        let shard = Request::Shard(ShardId::new(7), Call::Begin);
        let refused = told(letterbox(None), 3, &shard).await.unwrap_err();
        assert!(matches!(Mismatch::of(&refused), Some(Mismatch::Stranger)));
        let guests = Guests::new(NonZeroU32::MIN);
        let answered = told(letterbox(Some(guests)), 3, &shard).await;
        assert_eq!(answered.unwrap(), Reply::NoReplica);
    }

    #[tokio::test]
    async fn what_is_no_letter_is_not_answered() {
        assert_eq!(letterbox(None).answer(b"junk").await, b"");
    }
}
