//! The cards of each version of an app, read once.
//!
//! An app's component says what its procedures do on cards, which a
//! version never changes: they are read the first time a question meets
//! the version, by its digest, and kept.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use oleaph_storage::{Allowance, AppName, Body, Card, Digest, Language};

/// An app installed where a question is asked.
///
/// It names the app and the digest of its version, and carries the
/// version's body with what a call may use there if
/// [`Router::knows`](crate::Router::knows) said its cards are not known
/// yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    app: AppName,
    digest: Digest,
    body: Option<(Vec<u8>, Allowance)>,
}

impl Installed {
    /// The app `app`, of the version `digest`, with its `body` if its
    /// cards are not known yet.
    #[must_use]
    pub const fn new(app: AppName, digest: Digest, body: Option<(Vec<u8>, Allowance)>) -> Self {
        Self { app, digest, body }
    }
}

/// The cards read so far, by the digest of the version that says them.
#[derive(Debug, Default)]
pub(crate) struct Cards(Mutex<BTreeMap<Digest, Arc<[Card]>>>);

impl Cards {
    /// Whether the cards of the version `digest` were read.
    pub(crate) fn knows(&self, digest: Digest) -> bool {
        self.lock().contains_key(&digest)
    }

    /// The app `installed` and the cards its version says, read from its
    /// body the first time they read well. A component that says none
    /// has none; one that cannot say, as when it runs out of fuel, has
    /// none until it can.
    pub(crate) fn of(&self, installed: Installed) -> (AppName, Arc<[Card]>) {
        let Installed { app, digest, body } = installed;
        if let Some(cards) = self.lock().get(&digest) {
            return (app, Arc::clone(cards));
        }
        let Some(cards) = body.and_then(|(bytes, allowance)| {
            oleaph_storage::catalog(Language::Wasm, Body::new(digest, &bytes, allowance)).ok()
        }) else {
            return (app, Arc::from([]));
        };
        let cards: Arc<[Card]> = cards.into();
        let _kept = self.lock().insert(digest, Arc::clone(&cards));
        (app, cards)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<Digest, Arc<[Card]>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
