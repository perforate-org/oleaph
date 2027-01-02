//! What a GPU has to do for a model.

use super::step::{Times, Work};
use crate::Failed;

/// A GPU, or what stands in for one.
pub trait Device {
    /// Memory of the GPU.
    type Buffer;

    /// How many tokens are read at once, of one text or of many.
    const BATCH: usize;
    /// The bytes that a digit of an input takes.
    const DIGIT: usize;
    /// The ways to multiply a matrix, from that with the most tokens on. The last
    /// takes one.
    const TIMES: &'static [Times];

    /// Memory of `bytes`, all of them 0.
    fn room(&self, bytes: usize) -> Result<Self::Buffer, Failed>;

    /// Memory with the digits of a matrix, as this GPU multiplies with them.
    /// `planes` has for each row its first digits, one for each of `cols`, then
    /// its second, then its third.
    fn digits(&self, planes: &[i8], cols: usize) -> Result<Self::Buffer, Failed>;

    /// Writes `words` to the start of a buffer, after all steps that it was
    /// given.
    fn write(&self, to: &Self::Buffer, words: &[u32]) -> Result<(), Failed>;

    /// Reads `count` words from the start of a buffer, after all steps that it
    /// was given.
    fn read(&self, from: &Self::Buffer, count: usize) -> Result<Vec<u32>, Failed>;

    /// Does `steps` in their order. Each works on the same `rows`, and needs of
    /// those before it only what they made of its own row. Does not wait for
    /// them, and may tell only later that one failed.
    fn run(&self, rows: usize, steps: &[Work<'_, Self::Buffer>]) -> Result<(), Failed>;
}

/// The bytes of an array of these sizes.
pub(super) fn bytes(sizes: &[usize]) -> Result<usize, Failed> {
    sizes
        .iter()
        .try_fold(1_usize, |all, &size| all.checked_mul(size))
        .ok_or_else(|| Failed::new("the model is larger than any memory".to_owned()))
}

/// Memory with `words`.
pub(super) fn holding<D: Device>(
    device: &D,
    words: impl Iterator<Item = u32>,
) -> Result<D::Buffer, Failed> {
    let words: Vec<u32> = words.collect();
    let buffer = device.room(bytes(&[words.len(), 4])?)?;
    device.write(&buffer, &words)?;
    Ok(buffer)
}
