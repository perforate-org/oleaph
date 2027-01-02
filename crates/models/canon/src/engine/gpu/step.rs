//! What can be asked of a GPU.

/// A step of computing a model, in the order of `enum Step` in `steps.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Step {
    Measure,
    Split,
    Whole,
    Keep,
    KeepExponent,
    NormFactor,
    NormApply,
    Turn,
    Score,
    Highest,
    Share,
    Total,
    Weigh,
    Gather,
    Add,
    Gate,
    Pick,
    Choose,
    Leaves,
    /// Multiplies a matrix with a token.
    Multiply1,
    Multiply2,
    Multiply4,
    /// From here on with an NVIDIA GPU's instructions for matrices of whole
    /// numbers.
    Multiply16,
    Multiply32,
    Multiply64,
    Multiply128,
}

impl Step {
    /// Its number in `steps.h`.
    #[expect(
        clippy::as_conversions,
        reason = "an enumeration's number is only had with a cast"
    )]
    pub const fn number(self) -> u32 {
        self as u32
    }
}

/// How many buffers a step uses at most.
pub(super) const BUFFERS: usize = 6;
/// How many numbers a step is given at most.
pub(super) const NUMBERS: usize = 8;

/// A step and what it is done with.
#[derive(Debug)]
pub struct Work<'a, B> {
    step: Step,
    buffers: [Option<&'a B>; BUFFERS],
    numbers: [u32; NUMBERS],
    count: u32,
}

impl<'a, B> Work<'a, B> {
    /// Does the `step` from 0 up to `count`. What `buffers` and `numbers` are for
    /// is said where `steps.h` has the step.
    pub fn new(step: Step, buffers: &[&'a B], numbers: &[usize], count: usize) -> Self {
        Self {
            step,
            buffers: std::array::from_fn(|at| buffers.get(at).copied()),
            numbers: std::array::from_fn(|at| numbers.get(at).copied().map_or(0, number)),
            count: number(count),
        }
    }

    pub const fn step(&self) -> Step {
        self.step
    }

    pub const fn buffers(&self) -> &[Option<&'a B>; BUFFERS] {
        &self.buffers
    }

    pub const fn numbers(&self) -> &[u32; NUMBERS] {
        &self.numbers
    }

    pub const fn count(&self) -> u32 {
        self.count
    }
}

/// `length` as a GPU counts: `Shape::new` refuses a model with longer ones.
pub(super) fn number(length: usize) -> u32 {
    u32::try_from(length).unwrap_or(u32::MAX)
}

/// A way to multiply a matrix with several tokens at once.
#[derive(Debug, Clone, Copy)]
pub struct Times {
    step: Step,
    tokens: usize,
    fewest: usize,
}

impl Times {
    /// The `step` takes so many `tokens`, and is worth it from the `fewest` on:
    /// what it gives for the others nobody reads.
    pub const fn new(step: Step, tokens: usize, fewest: usize) -> Self {
        Self {
            step,
            tokens,
            fewest,
        }
    }

    pub const fn step(self) -> Step {
        self.step
    }

    /// How often it is done for `tokens`, and how many that makes.
    pub fn of(self, tokens: usize) -> (usize, usize) {
        let more = self.tokens.saturating_sub(self.fewest);
        let often = tokens
            .saturating_add(more)
            .checked_div(self.tokens)
            .unwrap_or(0);
        (often, often.saturating_mul(self.tokens))
    }
}
