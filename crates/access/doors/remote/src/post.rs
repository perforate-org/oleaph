//! Letters between programs and the members of committees, which a node passes
//! on: see [`oleaph_letters`].
//!
//! Nobody takes the word of the node for what either says, so it takes them to
//! Byzantine fault tolerant spaces as well, which the other acts do not reach.
//! It asks who a letter is from only to do no work for strangers, and takes it
//! to the nodes that it knows alone, by their keys: a client names no address.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::stream::{self, FuturesUnordered};
use futures_util::{Stream, StreamExt as _};
use hyper::body::{Bytes, Frame};
use oleaph_client::Client;
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::Principal;
use oleaph_letters::{Bag, Carried, Delivery};
use oleaph_net::{Wall, Way};
use parking_lot::Mutex;
use tokio::time::timeout;

use crate::{ALIVE, after_length};

/// How long the node goes by what it learned last, though it knows no node of a
/// key: anybody may name one that there is not.
const LATELY: Duration = Duration::from_secs(1);

/// Takes letters to the nodes that they are for.
#[derive(Debug)]
pub(crate) struct Postman {
    way: Way,
    client: Arc<Client<Way, Wall>>,
    /// The nodes, by the principals of their keys.
    nodes: Mutex<HashMap<Principal, (NodeId, Peer)>>,
    /// When it last asked which there are. Held while it asks.
    learned: tokio::sync::Mutex<Option<Instant>>,
}

impl Postman {
    /// One who goes by `way` to the nodes that `client` knows.
    pub(crate) fn new(way: Way, client: Arc<Client<Way, Wall>>) -> Self {
        Self {
            way,
            client,
            nodes: Mutex::default(),
            learned: tokio::sync::Mutex::default(),
        }
    }

    fn known(&self, to: &Principal) -> Option<(NodeId, Peer)> {
        self.nodes.lock().get(to).cloned()
    }

    fn note(&self) {
        let nodes = self.client.everyone().into_iter();
        let nodes = nodes.map(|(id, peer)| (Principal::of(peer.key().key()), (id, peer)));
        *self.nodes.lock() = nodes.collect();
    }

    /// The node whose key is of the principal `to`, and how it is reached.
    async fn find(&self, to: &Principal) -> Option<(NodeId, Peer)> {
        if let Some(found) = self.known(to) {
            return Some(found);
        }
        let mut learned = self.learned.lock().await;
        if let Some(found) = self.known(to) {
            return Some(found);
        }
        if learned.is_none_or(|at| at.elapsed() > LATELY) {
            self.note();
            if self.known(to).is_none() || learned.is_some() {
                let _heard = self.client.learn().await;
                self.client.learn_committees().await;
                self.note();
            }
            *learned = Some(Instant::now());
        }
        drop(learned);
        self.known(to)
    }

    /// Takes `letter` there, and brings the answer.
    async fn carry(&self, letter: &Delivery) -> Carried {
        let Some((node, peer)) = self.find(letter.to()).await else {
            return Carried::Unknown;
        };
        let answer = self.way.pass_on(node, &peer, &letter.letter()).await;
        answer.map_or_else(
            |_| {
                // It may be somewhere else by now.
                let _gone = self.nodes.lock().remove(letter.to());
                Carried::Lost
            },
            Carried::Answered,
        )
    }

    /// Takes the letters of `bag`, and brings each answer as it comes.
    pub(crate) fn deliver(
        self: Arc<Self>,
        bag: &Bag,
    ) -> impl Stream<Item = Result<Frame<Bytes>, Infallible>> + Send + use<> {
        let letters = bag.deliveries().map(|letter| {
            let postman = Arc::clone(&self);
            async move { postman.carry(&letter).await.encode(letter.place()) }
        });
        let under_way: FuturesUnordered<_> = letters.collect();
        stream::unfold(under_way, |mut under_way| async move {
            let frame = match timeout(ALIVE, under_way.next()).await {
                Ok(Some(carried)) => after_length(&carried),
                Ok(None) => return None,
                Err(_) => after_length(&[]),
            };
            Some((Ok(Frame::data(frame)), under_way))
        })
    }
}
