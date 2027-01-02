//! One layer: what a token takes from those before it, and what it makes of
//! that.

use rayon::prelude::*;

use super::{
    attention::{Angles, Attention, Spot},
    kept::Kept,
    norm::Norm,
};
use crate::{
    digits::{Kernel, Weights},
    files::{Files, Unfit},
    numbers::silu,
};

/// The numbers that one task takes through the gate.
const TASK: usize = 256;

#[derive(Debug)]
pub(crate) struct Layer {
    before: Norm,
    attention: Attention,
    between: Norm,
    gate: Weights,
    up: Weights,
    down: Weights,
}

impl Layer {
    /// The layer `at` of the model in `files`.
    pub(super) fn open(files: &Files, at: usize) -> Result<Self, Unfit> {
        let name = |name: &str| format!("model.layers.{at}.{name}.weight");
        Ok(Self {
            before: Norm::new(files.vector(&name("input_layernorm"))?),
            attention: Attention::open(files, at)?,
            between: Norm::new(files.vector(&name("post_attention_layernorm"))?),
            gate: files.matrix(&name("mlp.gate_proj"))?,
            up: files.matrix(&name("mlp.up_proj"))?,
            down: files.matrix(&name("mlp.down_proj"))?,
        })
    }

    /// Whether its matrices take and give `hidden` numbers.
    pub(super) fn fits(&self, hidden: usize) -> bool {
        let inner = self.down.cols();
        self.before.length() == hidden
            && self.between.length() == hidden
            && self.attention.fits(hidden)
            && [&self.gate, &self.up]
                .iter()
                .all(|matrix| matrix.cols() == hidden && matrix.rows() == inner)
            && self.down.rows() == hidden
    }

    /// What `make` makes of the matrices that give the queries, the keys and the
    /// values, and of that which takes what the heads took; then of the gate, of
    /// what goes through it, and of the last.
    #[cfg(gpu)]
    pub(crate) fn matrices<T>(&self, make: impl Fn(&Weights) -> T) -> [T; 7] {
        let [queries, keys, values, out] = self.attention.matrices(&make);
        let [gate, up, down] = [&self.gate, &self.up, &self.down].map(make);
        [queries, keys, values, out, gate, up, down]
    }

    /// The factors of the two norms of a token, and of a head's queries and keys.
    #[cfg(gpu)]
    pub(crate) fn norms(&self) -> [&[f32]; 4] {
        let [queries, keys] = self.attention.norms();
        [self.before.factors(), self.between.factors(), queries, keys]
    }

    /// Takes the tokens of `x`, a row for each of `spots`, through the layer.
    pub(super) fn pass(
        &self,
        x: &mut [f32],
        spots: &[Spot],
        kept: &mut [Kept],
        (angles, kernel): (&Angles, Kernel),
    ) {
        let given = self.before.scaled(x);
        add(
            x,
            &self.attention.taken(&given, spots, kept, (angles, kernel)),
        );
        let between = self.between.scaled(x);
        let mut gated = self.gate.times(&between, kernel);
        let up = self.up.times(&between, kernel);
        gated
            .par_chunks_mut(TASK)
            .zip(up.par_chunks(TASK))
            .for_each(|(part, others)| {
                for (gate, other) in part.iter_mut().zip(others) {
                    *gate = silu(*gate) * other;
                }
            });
        add(x, &self.down.times(&gated, kernel));
    }
}

fn add(x: &mut [f32], y: &[f32]) {
    for (number, more) in x.iter_mut().zip(y) {
        *number += more;
    }
}
