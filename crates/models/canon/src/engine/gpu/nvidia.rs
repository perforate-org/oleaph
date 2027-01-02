//! An NVIDIA GPU: the first that CUDA sees.
#![expect(unsafe_code, reason = "CUDA is a library in C")]

use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr,
    sync::Arc,
};

use super::{
    Gpu,
    device::{Device, bytes},
    step::{BUFFERS, NUMBERS, Step, Times, Work},
    tiles::tiled,
};
use crate::{Failed, Model};

unsafe extern "C" {
    /// What `error` says, for good.
    safe fn nvidia_problem(error: c_int) -> *const c_char;
    fn nvidia_count(count: *mut c_int) -> c_int;
    fn nvidia_room(bytes: usize, at: *mut *mut c_void) -> c_int;
    fn nvidia_free(at: *mut c_void);
    fn nvidia_write(to: *mut c_void, from: *const c_void, bytes: usize) -> c_int;
    fn nvidia_read(to: *mut c_void, from: *const c_void, bytes: usize) -> c_int;
    fn nvidia_run(
        step: u32,
        buffers: *const [*mut c_void; BUFFERS],
        numbers: *const [u32; NUMBERS],
        count: u32,
    ) -> c_int;
    /// At most [`CHAIN`] steps.
    fn nvidia_chain(
        steps: u32,
        rows: u32,
        most: u32,
        ids: *const u32,
        buffers: *const [*mut c_void; BUFFERS],
        numbers: *const [u32; NUMBERS],
        counts: *const u32,
    ) -> c_int;
}

/// The steps that are started at once at most.
const CHAIN: usize = 6;
/// The rows from which on steps are started at once: a row then stays in one
/// core, and fewer would leave the others without work.
const MANY: usize = 32;

/// An NVIDIA GPU.
#[derive(Debug)]
pub struct Nvidia(());

/// Memory of the GPU, and its bytes.
#[derive(Debug)]
pub struct Buffer(*mut c_void, usize);
// SAFETY: an address on the GPU, and CUDA is called from any thread.
unsafe impl Send for Buffer {}

impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: `nvidia_room` gave it, and it is freed once.
        unsafe { nvidia_free(self.0) }
    }
}

impl Buffer {
    /// Whether it has so many `bytes`.
    fn holds(&self, bytes: usize) -> Result<(), Failed> {
        if bytes > self.1 {
            return Err(Failed::new("a buffer is too small".to_owned()));
        }
        Ok(())
    }
}

/// What a call of CUDA came to.
fn done(error: c_int) -> Result<(), Failed> {
    if error == 0 {
        return Ok(());
    }
    // SAFETY: CUDA gives a text that ends with a zero and stays.
    let why = unsafe { CStr::from_ptr(nvidia_problem(error)) };
    Err(Failed::new(format!("the GPU: {}", why.to_string_lossy())))
}

impl Gpu<Nvidia> {
    /// Computes `model` on the first NVIDIA GPU, with `places` places for texts
    /// of up to `context` tokens each.
    ///
    /// # Errors
    ///
    /// Where there is none, or too little memory on it.
    pub fn nvidia(model: Arc<Model>, places: usize, context: usize) -> Result<Self, Failed> {
        let mut count = 0;
        // SAFETY: it writes the one number.
        done(unsafe { nvidia_count(&raw mut count) })?;
        if count == 0 {
            return Err(Failed::new("there is no NVIDIA GPU".to_owned()));
        }
        Self::with(Nvidia(()), model, places, context)
    }
}

impl Nvidia {
    fn start(work: &Work<'_, Buffer>) -> Result<(), Failed> {
        if work.count() == 0 {
            return Ok(());
        }
        let buffers = addresses(work);
        // SAFETY: `Gpu` gives each step the buffers that it wants, as large as it
        // wants them.
        done(unsafe {
            nvidia_run(
                work.step().number(),
                &raw const buffers,
                work.numbers(),
                work.count(),
            )
        })
    }

    fn start_all(rows: u32, steps: &[Work<'_, Buffer>]) -> Result<(), Failed> {
        let ids: Vec<u32> = steps.iter().map(|work| work.step().number()).collect();
        let buffers: Vec<_> = steps.iter().map(addresses).collect();
        let numbers: Vec<_> = steps.iter().map(|work| *work.numbers()).collect();
        let counts: Vec<u32> = steps.iter().map(Work::count).collect();
        let most = counts.iter().max().and_then(|most| most.checked_div(rows));
        // SAFETY: as in `start`, and each list has as many as there are steps.
        done(unsafe {
            nvidia_chain(
                super::number(steps.len()),
                rows,
                most.unwrap_or(0),
                ids.as_ptr(),
                buffers.as_ptr(),
                numbers.as_ptr(),
                counts.as_ptr(),
            )
        })
    }

    fn filled(&self, from: *const c_void, bytes: usize) -> Result<Buffer, Failed> {
        let buffer = self.room(bytes)?;
        // SAFETY: both have so many bytes, as callers say of `from`.
        done(unsafe { nvidia_write(buffer.0, from, bytes) })?;
        Ok(buffer)
    }
}

fn addresses(work: &Work<'_, Buffer>) -> [*mut c_void; BUFFERS] {
    work.buffers()
        .map(|buffer| buffer.map_or(ptr::null_mut(), |buffer| buffer.0))
}

impl Device for Nvidia {
    type Buffer = Buffer;

    const BATCH: usize = 128;
    const DIGIT: usize = 1;
    const TIMES: &'static [Times] = &[
        Times::new(Step::Multiply128, 128, 65),
        Times::new(Step::Multiply64, 64, 33),
        Times::new(Step::Multiply32, 32, 17),
        Times::new(Step::Multiply16, 16, 5),
        Times::new(Step::Multiply4, 4, 3),
        Times::new(Step::Multiply2, 2, 2),
        Times::new(Step::Multiply1, 1, 1),
    ];

    fn room(&self, bytes: usize) -> Result<Buffer, Failed> {
        let mut at = ptr::null_mut();
        // SAFETY: it writes the one address.
        let error = unsafe { nvidia_room(bytes, &raw mut at) };
        let buffer = Buffer(at, bytes);
        done(error).map(|()| buffer)
    }

    fn digits(&self, planes: &[i8], cols: usize) -> Result<Buffer, Failed> {
        let rows = planes
            .len()
            .checked_div(cols.saturating_mul(3))
            .unwrap_or(0);
        if !rows.is_multiple_of(16) || !cols.is_multiple_of(128) || cols >= 1 << 16 {
            let why = format!("matrices of {rows} rows and {cols} columns are not for NVIDIA GPUs");
            return Err(Failed::new(why));
        }
        let digits = tiled(planes, cols);
        self.filled(digits.as_ptr().cast(), digits.len())
    }

    fn write(&self, to: &Buffer, words: &[u32]) -> Result<(), Failed> {
        let bytes = bytes(&[words.len(), 4])?;
        to.holds(bytes)?;
        // SAFETY: both have so many bytes.
        done(unsafe { nvidia_write(to.0, words.as_ptr().cast(), bytes) })
    }

    fn read(&self, from: &Buffer, count: usize) -> Result<Vec<u32>, Failed> {
        let mut words = vec![0_u32; count];
        from.holds(size_of_val(&*words))?;
        // SAFETY: both have so many bytes.
        done(unsafe { nvidia_read(words.as_mut_ptr().cast(), from.0, size_of_val(&*words)) })?;
        Ok(words)
    }

    fn run(&self, rows: usize, steps: &[Work<'_, Buffer>]) -> Result<(), Failed> {
        if rows < MANY {
            return steps.iter().try_for_each(Self::start);
        }
        let rows = super::number(rows);
        steps
            .chunks(CHAIN)
            .try_for_each(|steps| Self::start_all(rows, steps))
    }
}
