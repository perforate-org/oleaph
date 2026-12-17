//! Routes a question asked in words to the procedure that answers it.
//!
//! Each app of a namespace says what its procedures do on
//! [`Card`]s. A question goes to the procedure whose card answers it,
//! with the arguments taken from the question by the card's parameters.
//! Only procedures that only read are offered: an answer to a question
//! writes nothing. When no card answers, the router abstains and the
//! question goes to search instead.
//!
//! The node's embedding model judges which card answers, when it has one
//! ([`Router::embedded`]); otherwise glev's routing hybrid does, as Gleaph
//! routes its questions ([`Router::new`]), which reads English only.

mod args;
mod cards;
mod judge;

use std::collections::BTreeSet;
use std::sync::Arc;

use glev_general_router::{OperationCard, ParameterSpec, extract_slots};
use glev_student::{HybridError, frozen_hybrid};
use oleaph_client::Routed;
use oleaph_infer::Embedder;
use oleaph_storage::{Access, AppName, Card, Digest, Kind};

pub use cards::Installed;
pub use judge::NEAR_ENOUGH;

/// The highest probability of the top card at which glev's hybrid still
/// abstains: Gleaph's default for a graph it has not calibrated.
pub const ABSTAIN_AT_MOST: f64 = 0.2;

/// A procedure of an app that a question may go to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    app: AppName,
    card: Card,
}

impl Offer {
    /// The procedure `card` says, of `app`.
    #[must_use]
    pub const fn new(app: AppName, card: Card) -> Self {
        Self { app, card }
    }

    /// The id the router knows it by: the app, then the procedure.
    fn id(&self) -> String {
        format!("{}/{}", self.app, self.card.name())
    }

    /// As glev's router reads it.
    fn operation(&self) -> OperationCard {
        OperationCard {
            id: self.id(),
            description: self.card.description().to_owned(),
            parameters: self
                .card
                .parameters()
                .iter()
                .map(|parameter| ParameterSpec {
                    name: parameter.name().to_owned(),
                    parameter_type: type_of(parameter.kind()).to_owned(),
                    required: parameter.need() == oleaph_storage::Need::Required,
                })
                .collect(),
            result: self.card.results().to_vec(),
        }
    }
}

/// The type glev's router reads for an argument of `kind`.
const fn type_of(kind: Kind) -> &'static str {
    match kind {
        Kind::Integer => "int",
        Kind::Boolean => "bool",
        Kind::Bytes => "bytes",
        Kind::Text | _ => "string",
    }
}

/// Why the router could not be made: its models did not load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unloaded(HybridError);

impl std::fmt::Display for Unloaded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the router's models did not load: {}", self.0)
    }
}

impl std::error::Error for Unloaded {}

/// Routes questions among the cards of the apps installed where they are
/// asked.
#[derive(Debug)]
pub struct Router {
    judge: judge::Judge,
    cards: cards::Cards,
}

impl Router {
    /// The router that judges with the hybrid that ships with glev, its
    /// models checked as they load.
    ///
    /// # Errors
    ///
    /// When a model that ships with glev does not check out.
    pub fn new() -> Result<Self, Unloaded> {
        frozen_hybrid()
            .map(|hybrid| Self::judging(judge::Judge::Glev(hybrid)))
            .map_err(Unloaded)
    }

    /// The router that judges with `model`: a card answers a question that
    /// lies at least [`NEAR_ENOUGH`] from it, in any language the model
    /// reads.
    #[must_use]
    pub fn embedded(model: Arc<Embedder>) -> Self {
        Self::judging(judge::Judge::Embedded(judge::Embedded::new(model)))
    }

    fn judging(judge: judge::Judge) -> Self {
        Self {
            judge,
            cards: cards::Cards::default(),
        }
    }

    /// Whether it has read the cards of the version `digest` of an app:
    /// if not, the next question it routes among them needs its body.
    #[must_use]
    pub fn knows(&self, digest: Digest) -> bool {
        self.cards.knows(digest)
    }

    /// Where `question` goes, among the procedures of the apps
    /// `installed` where it is asked: those that write are never offered.
    #[must_use]
    pub fn route_installed(&self, question: &str, installed: Vec<Installed>) -> Routed {
        let offers: Vec<Offer> = installed
            .into_iter()
            .flat_map(|installed| {
                let (app, cards) = self.cards.of(installed);
                cards
                    .iter()
                    .map(|card| Offer::new(app.clone(), card.clone()))
                    .collect::<Vec<_>>()
            })
            .collect();
        self.route(question, &offers)
    }

    /// Where `question` goes, among the procedures `offers` name: those
    /// that write are never offered.
    #[must_use]
    pub fn route(&self, question: &str, offers: &[Offer]) -> Routed {
        let Some(offer) = self.judge.choose(question, &readers(offers)) else {
            return Routed::Abstained;
        };
        let extraction = extract_slots(question, &offer.operation());
        args::fill(offer, &extraction, question)
    }
}

/// The offers of procedures that only read, each id once and described.
fn readers(offers: &[Offer]) -> Vec<&Offer> {
    let mut seen = BTreeSet::new();
    offers
        .iter()
        .filter(|offer| offer.card.access() == Access::Read)
        .filter(|offer| !offer.card.description().trim().is_empty())
        .filter(|offer| seen.insert(offer.id()))
        .collect()
}

#[cfg(test)]
mod tests;
