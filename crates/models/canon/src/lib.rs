//! Language models whose every bit is the same on every machine.
//!
//! The members of a `bft` shard are others' machines, and only count what
//! enough of them say alike. Two machines that run a model as usual say
//! different things: they add floating-point numbers in different orders. Here
//! every sum is one of whole numbers, which has no order, as in Canonifier
//! (arXiv 2612.08359), and what is left are single IEEE 754 operations in an
//! order that the code fixes. So whatever computes it, and whichever texts it
//! reads at once, a text gives the same next token, and the same numbers on
//! the way there.
//!
//! A [`Writer`] writes the answers to many requests at once with an [`Engine`]:
//! [`Cpu`] is one. On a Mac `Gpu<Apple>` is another, and with the feature
//! `nvidia`, for which `nvcc` is needed to build it, `Gpu<Nvidia>`.
#![expect(
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    reason = "a model is numbers, and a fused multiplication and addition would round otherwise"
)]

mod digits;
mod engine;
mod files;
mod model;
mod numbers;
mod sampling;
mod writer;

pub use engine::cpu::Cpu;
#[cfg(target_os = "macos")]
pub use engine::gpu::Apple;
#[cfg(feature = "emulated")]
pub use engine::gpu::Emulated;
#[cfg(gpu)]
pub use engine::gpu::Gpu;
#[cfg(feature = "nvidia")]
pub use engine::gpu::Nvidia;
pub use engine::{Engine, Failed, Part, Place};
pub use files::Unfit;
pub use model::Model;
pub use sampling::{Sampling, Seed, Temperature};
pub use writer::{Asked, Ended, Hears, Refused, Ticket, Writer, Wrote};

/// SHA-256 of something.
pub type Digest = [u8; 32];

/// A piece of text, as the model's own tokenizer numbers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Token(u32);

impl Token {
    /// The token of `number`.
    #[must_use]
    pub const fn new(number: u32) -> Self {
        Self(number)
    }

    /// Its number.
    #[must_use]
    pub const fn number(self) -> u32 {
        self.0
    }
}

#[cfg(test)]
#[expect(
    clippy::arithmetic_side_effects,
    clippy::integer_division,
    reason = "a test that overflows fails"
)]
mod tests;
