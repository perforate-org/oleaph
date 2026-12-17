//! Routing the questions clients ask in words to the procedures of the
//! apps installed on this node's replicas.
//!
//! Each app's component says what its procedures do on cards, which this
//! node reads once for each version of an app, by its digest, and keeps:
//! a version's cards never change. A question goes to the procedure
//! whose card [`oleaph_route::Router`] ranks first among the cards of
//! the apps the replica's shard has installed now.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use oleaph_client::Routed;
use oleaph_net::Replica;
use oleaph_route::{Offer, Router};
use oleaph_storage::{AppName, Body, Card, Digest, Fuel, Language};

/// The router and the cards of each version of an app it has read.
#[derive(Debug)]
pub struct Routes {
    router: Router,
    cards: Mutex<BTreeMap<Digest, Arc<[Card]>>>,
}

/// An app installed on a shard, the digest of its version, and the
/// version's body with the fuel it may burn if its cards are not read
/// yet.
type Installed = (AppName, Digest, Option<(Vec<u8>, Fuel)>);

impl Routes {
    /// Routing with `router`, no cards read yet.
    #[must_use]
    pub fn new(router: Router) -> Self {
        Self {
            router,
            cards: Mutex::default(),
        }
    }

    /// The cards of the version `digest` of an app, read from `body` the
    /// first time they read well. A component that says none has none;
    /// one that cannot say, as when it runs out of the shard's fuel, has
    /// none until it can.
    fn cards_of(&self, digest: Digest, body: Option<(Vec<u8>, Fuel)>) -> Arc<[Card]> {
        if let Some(cards) = self.lock().get(&digest) {
            return Arc::clone(cards);
        }
        let Some(cards) = body.and_then(|(bytes, fuel)| {
            oleaph_storage::catalog(Language::Wasm, Body::new(digest, &bytes, fuel)).ok()
        }) else {
            return Arc::from([]);
        };
        let cards: Arc<[Card]> = cards.into();
        let _kept = self.lock().insert(digest, Arc::clone(&cards));
        cards
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<Digest, Arc<[Card]>>> {
        self.cards.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl oleaph_net::Routing for Routes {
    fn route(&self, replica: &Replica, question: &str) -> Routed {
        let installed: Vec<Installed> = replica.read_local(|state| {
            let kv = state.kv();
            let known = self.lock();
            kv.apps()
                .map(|(app, digest)| {
                    let body = (!known.contains_key(&digest))
                        .then(|| kv.procedure(digest).map(|body| (body.to_vec(), kv.fuel())))
                        .flatten();
                    (app.clone(), digest, body)
                })
                .collect()
        });
        let offers: Vec<Offer> = installed
            .into_iter()
            .flat_map(|(app, digest, body)| {
                let cards = self.cards_of(digest, body);
                cards
                    .iter()
                    .map(|card| Offer::new(app.clone(), card.clone()))
                    .collect::<Vec<_>>()
            })
            .collect();
        self.router.route(question, &offers)
    }
}
