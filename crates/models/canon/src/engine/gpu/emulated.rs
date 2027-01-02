//! Does on a processor what a GPU does, so that it can be tested anywhere.
#![expect(
    unsafe_code,
    reason = "the steps are C++, as GPUs want them, and share memory between threads"
)]

use std::{cell::UnsafeCell, ptr::null_mut, sync::Arc};

use rayon::prelude::*;

use super::{
    Gpu,
    device::Device,
    step::{BUFFERS, NUMBERS, Step, Times, Work},
};
use crate::{Failed, Model};

unsafe extern "C" {
    /// Does those of a step from `from` up to `to`.
    fn canon_run(
        step: u32,
        buffers: *const *mut Pair,
        numbers: *const [u32; NUMBERS],
        from: u32,
        to: u32,
    );
    #[cfg(test)]
    safe fn canon_op(op: u32, a: u64, b: u64) -> u64;
}

/// A processor that does what a GPU does.
#[derive(Debug)]
#[non_exhaustive]
pub struct Emulated;

/// Two words, aligned for any number.
#[derive(Debug, Clone, Copy, Default)]
#[repr(C, align(8))]
struct Pair([u32; 2]);

/// Memory.
#[derive(Debug)]
pub struct Buffer(UnsafeCell<Vec<Pair>>);

impl Gpu<Emulated> {
    /// Computes `model` as a GPU does, with `places` places for texts of up to
    /// `context` tokens each.
    ///
    /// # Errors
    ///
    /// Where there is too little memory to count.
    pub fn emulated(model: Arc<Model>, places: usize, context: usize) -> Result<Self, Failed> {
        Self::with(Emulated, model, places, context)
    }
}

/// Where the buffers of a step are.
struct Addresses([*mut Pair; BUFFERS]);
// SAFETY: only `canon_run` uses them, each thread for other parts of a step, and
// these write to places of their own.
unsafe impl Sync for Addresses {}

/// How many parts a step is cut into, to be done side by side.
const PARTS: u32 = 64;

impl Buffer {
    /// Room for so many `bytes`.
    fn new(bytes: usize) -> Self {
        Self(UnsafeCell::new(vec![Pair::default(); bytes.div_ceil(8)]))
    }

    fn address(&self) -> *mut Pair {
        // SAFETY: nobody else has it meanwhile: `run` waits for all that it
        // starts, and a buffer is never used by two threads.
        unsafe { (*self.0.get()).as_mut_ptr() }
    }
}

impl Device for Emulated {
    type Buffer = Buffer;

    const BATCH: usize = 64;
    const DIGIT: usize = 4;
    const TIMES: &'static [Times] = &[
        Times::new(Step::Multiply4, 4, 3),
        Times::new(Step::Multiply2, 2, 2),
        Times::new(Step::Multiply1, 1, 1),
    ];

    fn room(&self, bytes: usize) -> Result<Buffer, Failed> {
        Ok(Buffer::new(bytes))
    }

    fn digits(&self, planes: &[i8], _cols: usize) -> Result<Buffer, Failed> {
        let words: Vec<u32> = planes
            .chunks(4)
            .map(|digits| {
                let digit = |at| digits.get(at).copied().unwrap_or(0_i8);
                u32::from_ne_bytes(std::array::from_fn(|at| digit(at).cast_unsigned()))
            })
            .collect();
        let buffer = Buffer::new(planes.len());
        self.write(&buffer, &words)?;
        Ok(buffer)
    }

    fn write(&self, to: &Buffer, words: &[u32]) -> Result<(), Failed> {
        // SAFETY: as in `Buffer::address`.
        let all = unsafe { &mut *to.0.get() };
        if words.len().div_ceil(2) > all.len() {
            return Err(Failed::new("a buffer is too small".to_owned()));
        }
        for (own, word) in all.iter_mut().flat_map(|pair| &mut pair.0).zip(words) {
            *own = *word;
        }
        Ok(())
    }

    fn read(&self, from: &Buffer, count: usize) -> Result<Vec<u32>, Failed> {
        // SAFETY: as in `Buffer::address`.
        let all = unsafe { &*from.0.get() };
        Ok(all.iter().flat_map(|pair| pair.0).take(count).collect())
    }

    fn run(&self, _rows: usize, steps: &[Work<'_, Buffer>]) -> Result<(), Failed> {
        for work in steps {
            let (step, numbers, count) = (work.step().number(), *work.numbers(), work.count());
            let address = |buffer: Option<&Buffer>| buffer.map_or(null_mut(), Buffer::address);
            let addresses = &Addresses(work.buffers().map(address));
            let part = count.div_ceil(PARTS).max(1);
            (0..count.div_ceil(part)).into_par_iter().for_each(|at| {
                let from = at.saturating_mul(part);
                let to = from.saturating_add(part).min(count);
                // SAFETY: `Gpu` gives each step the buffers that it wants, as
                // large as it wants them.
                unsafe {
                    canon_run(step, addresses.0.as_ptr(), &raw const numbers, from, to);
                }
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::canon_op;
    use crate::numbers::{double, exp2};

    /// Numbers of all kinds: close to each other or not, with few bits or many,
    /// and zeros.
    fn number() -> impl Strategy<Value = f64> {
        let kind = prop_oneof![
            4 => 1020_u64..1027,
            4 => 900_u64..1150,
            1 => 870_u64..905,
        ];
        // How many of the fraction are 0.
        let bits = prop_oneof![Just(0_u32), 0_u32..53];
        let some = (kind, any::<u64>(), bits, any::<bool>()).prop_map(|(high, low, bits, less)| {
            let fraction = (low >> 12) & (u64::MAX << bits);
            f64::from_bits((u64::from(less) << 63) | (high << 52) | fraction)
        });
        prop_oneof![20 => some, 1 => Just(0.0), 1 => Just(-0.0)]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(20_000))]

        /// Binary64 in whole numbers against the processor's own.
        #[test]
        fn whole_numbers_do_what_binary64_does(
            x in number(),
            other in number(),
            near in prop::option::of(0_u64..4),
            bits in any::<u32>(),
            whole in any::<i64>(),
            down in 0_u32..64,
        ) {
            // No number that is used is smaller than binary64's normal ones.
            let near = near.filter(|_| x != 0.0);
            let y = near.map_or(other, |near| f64::from_bits(x.to_bits() ^ near));
            let (a, b) = (x.to_bits(), y.to_bits());
            prop_assert_eq!(canon_op(0, a, b), (x + y).to_bits());
            prop_assert_eq!(canon_op(0, a, b ^ (1 << 63)), (x - y).to_bits());
            prop_assert_eq!(canon_op(1, a, b), (x * y).to_bits());
            if y != 0.0 {
                prop_assert_eq!(canon_op(2, a, b), (x / y).to_bits());
            }
            if x > 0.0 {
                prop_assert_eq!(canon_op(3, a, 0), x.sqrt().to_bits());
            }
            #[expect(
                clippy::as_conversions,
                clippy::cast_possible_truncation,
                reason = "it is what is tested"
            )]
            let (single, rounded) = (x as f32, x.round_ties_even() as i64);
            prop_assert_eq!(canon_op(4, a, 0), u64::from(single.to_bits()));
            let narrow = f32::from_bits(bits);
            if narrow.is_finite() {
                let wide = f64::from(narrow).to_bits();
                prop_assert_eq!(canon_op(5, u64::from(bits), 0), wide);
            }
            let whole = whole.checked_shr(down).unwrap_or(0);
            prop_assert_eq!(canon_op(6, whole.cast_unsigned(), 0), double(whole).to_bits());
            if x.abs() < 1e18 {
                prop_assert_eq!(canon_op(7, a, 0).cast_signed(), rounded);
            }
            prop_assert_eq!(canon_op(8, a, 0), exp2(x).to_bits());
        }
    }
}
