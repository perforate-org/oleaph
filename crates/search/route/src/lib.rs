//! Routes a question asked in words to the procedure that answers it.
//!
//! Each app of a namespace says what its procedures do on
//! [`Card`]s. A question goes to the procedure whose card glev's routing
//! hybrid ranks first, the reranker over the cards' features with an
//! n-gram student and a static embedding (`glev_student::frozen_hybrid`,
//! as Gleaph routes its questions), with the arguments taken from the
//! question by the card's parameters. Only procedures that only read are
//! offered: an answer to a question writes nothing.
//!
//! The router abstains, and the question goes to search instead, when
//! the question is out of scope by glev's rule, when it is nearer the
//! hybrid's "none of these" card than every card, or when the top card's
//! probability is at most [`ABSTAIN_AT_MOST`]. The probabilities are
//! shared among the cards offered, so with one card only the first two
//! can make it abstain.

mod args;
mod cards;

use std::collections::BTreeSet;

use glev_general_router::context::SCHEMA_VERSION;
use glev_general_router::{
    GraphSchema, OperationCard, ParameterSpec, RoutingContext, extract_slots, rule_abstain,
};
use glev_student::{HybridError, frozen_hybrid};
use oleaph_client::Routed;
use oleaph_storage::{Access, AppName, Card, Digest, Kind};

pub use cards::Installed;

/// The highest probability of the top card at which the router still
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

/// Routes questions with the hybrid that ships with glev, among the
/// cards of the apps installed where they are asked.
#[derive(Debug)]
pub struct Router {
    hybrid: glev_student::Hybrid<'static>,
    cards: cards::Cards,
}

impl Router {
    /// The router, its models checked as they load.
    ///
    /// # Errors
    ///
    /// When a model that ships with glev does not check out.
    pub fn new() -> Result<Self, Unloaded> {
        frozen_hybrid()
            .map(|hybrid| Self {
                hybrid,
                cards: cards::Cards::default(),
            })
            .map_err(Unloaded)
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
        let offered = readers(offers);
        let context = RoutingContext {
            schema_version: SCHEMA_VERSION,
            graph: GraphSchema::default(),
            operations: offered.iter().map(|offer| offer.operation()).collect(),
            abstain_option: "none-of-these".to_owned(),
        };
        if context.validate().is_err() || rule_abstain(question) {
            return Routed::Abstained;
        }
        let (probabilities, none_wins) = self.hybrid.route(question, &context);
        let top = probabilities
            .iter()
            .zip(&offered)
            .max_by(|(left, _), (right, _)| left.1.total_cmp(&right.1));
        let Some(((_, probability), offer)) = top else {
            return Routed::Abstained;
        };
        if none_wins || *probability <= ABSTAIN_AT_MOST {
            return Routed::Abstained;
        }
        let extraction = extract_slots(question, &offer.operation());
        args::fill(offer, &extraction)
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
