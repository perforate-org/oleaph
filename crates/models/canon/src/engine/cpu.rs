//! The model on a processor.

use std::sync::Arc;

use rayon::prelude::*;

use super::{Engine, Failed, Part, Place};
use crate::{
    Digest, Model, Token,
    digits::Kernel,
    model::{Kept, Spot, root},
};

/// The tokens that are read at once: more hardly make each faster.
const BATCH: usize = 64;

/// Computes a model on this machine's processor, with the threads that rayon
/// has where it is called.
#[derive(Debug)]
pub struct Cpu {
    model: Arc<Model>,
    kernel: Kernel,
    /// By layer, then by place.
    kept: Vec<Vec<Kept>>,
    /// How many tokens were read at each place.
    lengths: Vec<usize>,
    context: usize,
}

impl Cpu {
    /// With `places` places for texts of up to `context` tokens each, or as many
    /// as the model was made for.
    #[must_use]
    pub fn new(model: Arc<Model>, places: usize, context: usize) -> Self {
        let kernel = Kernel::all().next().unwrap_or(Kernel::Plain);
        Self::with(model, (places, context), kernel)
    }

    pub(crate) fn with(
        model: Arc<Model>,
        (places, context): (usize, usize),
        kernel: Kernel,
    ) -> Self {
        let texts = || (0..places).map(|_| Kept::default()).collect();
        Self {
            kernel,
            kept: model.layers().map(|_| texts()).collect(),
            lengths: vec![0; places],
            context: context.min(model.context()),
            model,
        }
    }

    /// Where the tokens of `parts` are, in their order.
    fn spots(&mut self, parts: &[Part<'_>]) -> Vec<Spot> {
        let mut spots = Vec::new();
        for part in parts {
            let text = part.place().number();
            if let Some(length) = self.lengths.get_mut(text) {
                let from = *length;
                *length = from.saturating_add(part.tokens().len());
                spots.extend((from..*length).map(|position| Spot::new(text, position)));
            }
        }
        spots
    }
}

impl Engine for Cpu {
    fn model(&self) -> Digest {
        self.model.digest()
    }

    fn places(&self) -> usize {
        self.lengths.len()
    }

    fn context(&self) -> usize {
        self.context
    }

    fn batch(&self) -> usize {
        BATCH
    }

    fn knows(&self, token: Token) -> bool {
        self.model.knows(token)
    }

    fn read(&mut self, parts: &[Part<'_>]) -> Result<Vec<Vec<Token>>, Failed> {
        let tokens: Vec<Token> = parts.iter().flat_map(Part::tokens).copied().collect();
        let spots = self.spots(parts);
        let x = self
            .model
            .read(&tokens, &spots, &mut self.kept, self.kernel);
        // Which tokens one is picked after, and how.
        let (how, rows): (Vec<_>, Vec<_>) = parts
            .iter()
            .flat_map(|part| (0..part.tokens().len()).map(move |at| (at, part)))
            .zip(&spots)
            .zip(x.chunks_exact(self.model.width()))
            .filter(|(((at, part), _), _)| part.picks(*at))
            .map(|(((_, part), spot), row)| ((part.sampling(), spot.next()), row))
            .unzip();
        let picked: Vec<Token> = self
            .model
            .logits(&rows, self.kernel)
            .par_chunks_exact(self.model.vocabulary())
            .zip(how)
            .map(|(logits, (sampling, position))| sampling.pick(logits, position))
            .collect();
        let mut rest = picked.into_iter();
        let count = |part: &Part<'_>| {
            (0..part.tokens().len())
                .filter(|&at| part.picks(at))
                .count()
        };
        Ok(parts
            .iter()
            .map(|part| rest.by_ref().take(count(part)).collect())
            .collect())
    }

    fn keep(&mut self, place: Place, length: usize) {
        if let Some(own) = self.lengths.get_mut(place.number()) {
            *own = length.min(*own);
        }
        for kept in &mut self.kept {
            if let Some(kept) = kept.get_mut(place.number()) {
                kept.truncate(length);
            }
        }
    }

    fn memory(&mut self, place: Place) -> Result<Digest, Failed> {
        let layers: Vec<&Kept> = self
            .kept
            .iter()
            .filter_map(|layer| layer.get(place.number()))
            .collect();
        Ok(root(&layers))
    }
}
