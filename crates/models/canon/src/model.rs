//! Qwen3: its numbers as this crate computes with them.

mod attention;
mod kept;
mod layer;
mod norm;

use std::path::Path;

pub(crate) use attention::Spot;
pub(crate) use kept::{Kept, root};
#[cfg(gpu)]
pub(crate) use kept::{LEAF, tree};
pub(crate) use layer::Layer;

use self::{attention::Angles, norm::Norm};
use crate::{
    Digest, Token,
    digits::{Kernel, Weights},
    files::{Files, Halves, Unfit},
};

/// The pairs of numbers of a head, which its position turns.
const HALF: usize = 64;
/// The numbers of a head.
pub(crate) const HEAD: usize = 2 * HALF;
/// The heads that have keys and values of their own.
pub(crate) const KEPT: usize = 8;

/// A model, ready to be computed on a processor.
#[derive(Debug)]
pub struct Model {
    digest: Digest,
    embedding: Halves,
    layers: Vec<Layer>,
    norm: Norm,
    head: Weights,
    angles: Angles,
}

impl Model {
    /// The model in the directory `path`, as it is published: `config.json` and
    /// files of the safetensors format.
    ///
    /// # Errors
    ///
    /// As [`Unfit`] says.
    pub fn open(path: &Path) -> Result<Self, Unfit> {
        let files = Files::open(path)?;
        let context = files.context(HEAD, KEPT)?;
        let embedding = files.halves("model.embed_tokens.weight")?;
        let layers = (0..files.layers())
            .map(|layer| Layer::open(&files, layer))
            .collect::<Result<_, _>>()?;
        // Smaller models have no matrix of their own for it.
        let own = "lm_head.weight";
        let head = if files.has(own) {
            files.matrix(own)?
        } else {
            Weights::new(embedding.rows(), embedding.cols(), |row, out| {
                embedding.read(row, out);
            })
        };
        let model = Self {
            digest: files.digest()?,
            layers,
            norm: Norm::new(files.vector("model.norm.weight")?),
            head,
            angles: Angles::new(context),
            embedding,
        };
        model
            .fits()
            .then_some(model)
            .ok_or_else(|| Unfit::Other("its matrices do not fit each other".to_owned()))
    }

    /// Whether each matrix takes as many numbers as what it is given has.
    fn fits(&self) -> bool {
        let hidden = self.embedding.cols();
        self.norm.length() == hidden
            && self.head.cols() == hidden
            && self.head.rows() == self.embedding.rows()
            && self.layers.iter().all(|layer| layer.fits(hidden))
    }

    /// Which model it is: SHA-256 of its one file of numbers, or of those of
    /// all files in the order of their names.
    #[must_use]
    pub const fn digest(&self) -> Digest {
        self.digest
    }

    /// The most tokens of a text that it was made for.
    #[must_use]
    pub const fn context(&self) -> usize {
        self.angles.positions()
    }

    /// Whether it knows `token`.
    #[must_use]
    pub fn knows(&self, token: Token) -> bool {
        usize::try_from(token.number()).is_ok_and(|number| number < self.embedding.rows())
    }

    pub(crate) fn layers(&self) -> impl ExactSizeIterator<Item = &Layer> {
        self.layers.iter()
    }

    /// What `make` makes of what gives the logits: the factors of a norm, and a
    /// matrix.
    #[cfg(gpu)]
    pub(crate) fn last<T>(&self, make: impl FnOnce(&[f32], &Weights) -> T) -> T {
        make(self.norm.factors(), &self.head)
    }

    /// The cosine and sine by which each of the first `positions` turns each pair
    /// of numbers of a head.
    #[cfg(gpu)]
    pub(crate) fn turns(&self, positions: usize) -> Vec<f32> {
        self.angles.first(positions)
    }

    /// The numbers of each of `tokens` before the first layer.
    pub(crate) fn embedded(&self, tokens: &[Token]) -> Vec<f32> {
        let hidden = self.embedding.cols();
        let mut x = vec![0.0; tokens.len().saturating_mul(hidden)];
        for (row, token) in x.chunks_exact_mut(hidden).zip(tokens) {
            self.embedding
                .read(usize::try_from(token.number()).unwrap_or(usize::MAX), row);
        }
        x
    }

    /// Reads a token at each of `spots`, each after those before it in its text.
    /// `kept` holds the keys and values of each layer, for each text. Gives the
    /// numbers of each token after the last layer.
    pub(crate) fn read(
        &self,
        tokens: &[Token],
        spots: &[Spot],
        kept: &mut [Vec<Kept>],
        kernel: Kernel,
    ) -> Vec<f32> {
        let mut x = self.embedded(tokens);
        for (layer, texts) in self.layers.iter().zip(kept) {
            layer.pass(&mut x, spots, texts, (&self.angles, kernel));
        }
        x
    }

    /// The logits of each token that may come after the one whose numbers `row`
    /// gives.
    pub(crate) fn logits(&self, rows: &[&[f32]], kernel: Kernel) -> Vec<f32> {
        self.head.times(&self.norm.scaled(&rows.concat()), kernel)
    }

    /// The numbers of a token between layers.
    pub(crate) const fn width(&self) -> usize {
        self.embedding.cols()
    }

    /// How many tokens it knows.
    pub(crate) const fn vocabulary(&self) -> usize {
        self.head.rows()
    }
}
