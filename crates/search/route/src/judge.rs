//! Which card, if any, answers a question.
//!
//! Two judges choose. glev's routing hybrid ships inside the node, but its
//! models were trained on Gleaph's English questions over a graph's
//! catalog: a question in another language than its card's, or one its
//! movie-catalogue rule takes for out of scope ("how many …", "いくつ"),
//! never reaches a card. When the node carries an embedding model
//! (`--embedder`, the one that embeds searchable spaces), the model
//! judges instead: it places a question near the card that describes it
//! whatever the language either is written in, so the card nearest the
//! question answers it when it lies near enough.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use glev_general_router::context::SCHEMA_VERSION;
use glev_general_router::{GraphSchema, RoutingContext, rule_abstain};
use glev_student::{Hybrid, frozen_hybrid};
use oleaph_infer::Embedder;
use sextant_index::F32Row;

use crate::{ABSTAIN_AT_MOST, Procedure};

/// The least dot product of a question's embedding with its card's at
/// which the card answers it.
///
/// Chosen with bekko-embedding-v1-a8m on 30 questions over five English
/// cards (`a_model_routes_across_languages` keeps most of them): 12 of 14
/// that a card answered, in English or Japanese, lay at 0.30 to 0.60 from
/// it, and 15 of 16 that none answered lay below 0.29 from every card.
/// The rest crossed: "how much energy does Bob have" lay at 0.26 from the
/// stamina card, and 円周率を教えて ("tell me pi") at 0.33 from the notes
/// card. A question routed wrongly to a procedure that reads is asked
/// for arguments or answered by it; one that abstains wrongly is searched.
pub const NEAR_ENOUGH: f32 = 0.30;

/// How many cards' embeddings are kept: past it, all are dropped and made
/// again as questions meet them.
const MOST_KEPT: usize = 4096;

/// glev's routing hybrid, whose models take some fifteen megabytes: made of
/// them once a question first needs it. They are part of the program, and a
/// test rules out a program whose models do not check out.
static HYBRID: LazyLock<Option<Hybrid<'static>>> = LazyLock::new(|| frozen_hybrid().ok());

/// What chooses the card that answers a question.
#[derive(Debug)]
pub(crate) enum Judge {
    /// glev's routing hybrid and its rule.
    Glev,
    /// An embedding model, by how near a question lies to each card.
    Embedded(Embedded),
}

impl Judge {
    /// The offer among `offered` that answers `question`, or none.
    pub(crate) fn choose<'a>(
        &self,
        question: &str,
        offered: &[&'a Procedure],
    ) -> Option<&'a Procedure> {
        match self {
            Self::Glev => by_glev(question, offered),
            Self::Embedded(embedded) => embedded.choose(question, offered),
        }
    }
}

/// The offer glev's hybrid ranks first, unless its rule puts `question`
/// out of scope, the question lies nearer its "none of these" card than
/// every card, or the top card's probability is at most
/// [`ABSTAIN_AT_MOST`]. The probabilities are shared among the cards
/// offered, so with one card only the first two can make it abstain.
fn by_glev<'a>(question: &str, offered: &[&'a Procedure]) -> Option<&'a Procedure> {
    let context = RoutingContext {
        schema_version: SCHEMA_VERSION,
        graph: GraphSchema::default(),
        operations: offered
            .iter()
            .map(|offer| crate::operation(offer))
            .collect(),
        abstain_option: "none-of-these".to_owned(),
    };
    if context.validate().is_err() || rule_abstain(question) {
        return None;
    }
    let (probabilities, none_wins) = HYBRID.as_ref()?.route(question, &context);
    let ((_, probability), offer) = probabilities
        .iter()
        .zip(offered)
        .max_by(|(left, _), (right, _)| left.1.total_cmp(&right.1))?;
    (!none_wins && *probability > ABSTAIN_AT_MOST).then_some(*offer)
}

/// An embedding model and the embeddings of the cards it has met.
pub(crate) struct Embedded {
    model: Arc<Embedder>,
    /// By the description embedded: the embedding's components, little
    /// endian, as sextant reads a row.
    cards: Mutex<BTreeMap<String, Arc<[u8]>>>,
}

impl std::fmt::Debug for Embedded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Embedded")
            .field("dims", &self.model.dims())
            .finish_non_exhaustive()
    }
}

impl Embedded {
    pub(crate) fn new(model: Arc<Embedder>) -> Self {
        Self {
            model,
            cards: Mutex::default(),
        }
    }

    /// The offer whose card lies nearest `question`, if near enough. A
    /// question or card the model cannot embed answers nothing.
    fn choose<'a>(&self, question: &str, offered: &[&'a Procedure]) -> Option<&'a Procedure> {
        let asked = self.model.embed(question).ok()?;
        nearest(offered.iter().filter_map(|offer| {
            let card = self.card(offer.card().description())?;
            Some((F32Row::new(&card).dot(asked.as_slice()), *offer))
        }))
    }

    /// The embedding of a card that says `description`.
    fn card(&self, description: &str) -> Option<Arc<[u8]>> {
        if let Some(kept) = self.lock().get(description) {
            return Some(Arc::clone(kept));
        }
        let embedding: Arc<[u8]> = self
            .model
            .embed(description)
            .ok()?
            .as_slice()
            .iter()
            .flat_map(|component| component.to_le_bytes())
            .collect();
        self.keep(description, Arc::clone(&embedding));
        Some(embedding)
    }

    /// Keeps `embedding` as the card's that says `description`.
    fn keep(&self, description: &str, embedding: Arc<[u8]>) {
        let mut kept = self.lock();
        if kept.len() >= MOST_KEPT {
            kept.clear();
        }
        let _replaced = kept.insert(description.to_owned(), embedding);
    }

    /// How many cards' embeddings it keeps.
    #[cfg(test)]
    fn kept(&self) -> usize {
        self.lock().len()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Arc<[u8]>>> {
        self.cards.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The offer of the nearest of `scored`, by dot product (the first of
/// those tied), if it is at least [`NEAR_ENOUGH`].
pub(crate) fn nearest<'a>(
    scored: impl Iterator<Item = (f32, &'a Procedure)>,
) -> Option<&'a Procedure> {
    scored
        .fold(
            None,
            |best: Option<(f32, &Procedure)>, (score, offer)| match best {
                Some((top, _)) if top >= score => best,
                _ => Some((score, offer)),
            },
        )
        .filter(|(score, _)| *score >= NEAR_ENOUGH)
        .map(|(_, offer)| offer)
}

#[cfg(test)]
mod tests;
