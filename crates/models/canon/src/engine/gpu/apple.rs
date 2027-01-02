//! An Apple GPU, by Metal.
#![expect(unsafe_code, reason = "Metal is a library in Objective-C")]

use std::{cell::RefCell, ffi::c_void, mem, ptr::NonNull, slice, sync::Arc};

use objc2::{
    rc::{Retained, autoreleasepool},
    runtime::ProtocolObject,
};
use objc2_foundation::{NSError, NSString};
use objc2_metal::{
    MTLBuffer, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder as _, MTLCommandQueue,
    MTLComputeCommandEncoder, MTLComputePipelineState, MTLCreateSystemDefaultDevice, MTLDevice,
    MTLLibrary as _, MTLResourceOptions, MTLSize,
};

use super::{
    Gpu,
    device::{Device, bytes},
    step::{NUMBERS, Step, Times, Work},
};
use crate::{Failed, Model};

// `MTLCreateSystemDefaultDevice` finds a GPU only where this is linked.
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {}

/// The threads that run as one, as `steps.h` has it.
const LANES: usize = 32;
/// The most threads that share memory: none of the steps needs it.
const GROUP: usize = 256;
/// Where `steps.h` has the numbers of a step.
const NUMBERS_AT: usize = 7;
/// The steps that the GPU is given at once: it starts on them while more are
/// written down, and is not asked too often.
const TOGETHER: usize = 64;

/// How many threads a row of a step has.
#[derive(Debug, Clone, Copy)]
enum Threads {
    One,
    Lanes,
}

/// What each step is called in `steps.h` and `apple.metal`.
const NAMES: [(Step, &str, Threads); 22] = [
    (Step::Measure, "measure", Threads::Lanes),
    (Step::Split, "split", Threads::One),
    (Step::Whole, "whole", Threads::One),
    (Step::Keep, "keep", Threads::One),
    (Step::KeepExponent, "keep_exponent", Threads::One),
    (Step::NormFactor, "norm_factor", Threads::Lanes),
    (Step::NormApply, "norm_apply", Threads::One),
    (Step::Turn, "turn", Threads::One),
    (Step::Score, "score", Threads::One),
    (Step::Highest, "highest", Threads::Lanes),
    (Step::Share, "share", Threads::One),
    (Step::Total, "total", Threads::Lanes),
    (Step::Weigh, "weigh", Threads::One),
    (Step::Gather, "gather", Threads::One),
    (Step::Add, "add", Threads::One),
    (Step::Gate, "gate", Threads::One),
    (Step::Pick, "pick", Threads::One),
    (Step::Choose, "choose", Threads::Lanes),
    (Step::Leaves, "leaves", Threads::One),
    (Step::Multiply1, "multiply1", Threads::Lanes),
    (Step::Multiply2, "multiply2", Threads::Lanes),
    (Step::Multiply4, "multiply4", Threads::Lanes),
];

/// An Apple GPU.
#[derive(Debug)]
pub struct Apple {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    programs: Vec<Program>,
    commands: RefCell<Commands>,
}

/// A step, ready to run.
#[derive(Debug)]
struct Program {
    step: Step,
    threads: Threads,
    pipeline: Retained<ProtocolObject<dyn MTLComputePipelineState>>,
}

/// What the GPU is asked to do.
#[derive(Debug, Default)]
struct Commands {
    open: Option<Open>,
    /// Those that the GPU has, in their order.
    sent: Vec<Retained<ProtocolObject<dyn MTLCommandBuffer>>>,
}
// SAFETY: Metal wants that no two threads write down the same commands at the
// same time, not that it is always the same one.
#[expect(clippy::non_send_fields_in_send_ty, reason = "said above")]
unsafe impl Send for Commands {}

/// Commands that are being written down.
#[derive(Debug)]
struct Open {
    commands: Retained<ProtocolObject<dyn MTLCommandBuffer>>,
    encoder: Retained<ProtocolObject<dyn MTLComputeCommandEncoder>>,
    steps: usize,
}

/// Memory that the processor shares with the GPU.
#[derive(Debug)]
pub struct Buffer(Retained<ProtocolObject<dyn MTLBuffer>>);
// SAFETY: Metal lets any thread use a buffer. Its numbers are read and written
// only while no step runs.
#[expect(clippy::non_send_fields_in_send_ty, reason = "said above")]
unsafe impl Send for Buffer {}

impl Buffer {
    /// Where its `count` words are.
    fn words(&self, count: usize) -> Result<NonNull<u32>, Failed> {
        if bytes(&[count, 4])? > self.0.length() {
            return Err(Failed::new("a buffer is too small".to_owned()));
        }
        Ok(self.0.contents().cast())
    }
}

fn none(what: &str) -> Failed {
    Failed::new(format!("the GPU gives no {what}"))
}

fn said(what: &str, error: &NSError) -> Failed {
    Failed::new(format!("{what}: {}", error.localizedDescription()))
}

impl Gpu<Apple> {
    /// Computes `model` on the GPU of this Mac, with `places` places for texts of
    /// up to `context` tokens each.
    ///
    /// # Errors
    ///
    /// Where its GPU is not one of Apple's, or there is too little memory.
    pub fn apple(model: Arc<Model>, places: usize, context: usize) -> Result<Self, Failed> {
        let device = autoreleasepool(|_| Apple::new())?;
        Self::with(device, model, places, context)
    }
}

impl Apple {
    fn new() -> Result<Self, Failed> {
        let device = MTLCreateSystemDefaultDevice().ok_or_else(|| none("access"))?;
        let source =
            include_str!("apple.metal").replace("#include \"steps.h\"", include_str!("steps.h"));
        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(&source), None)
            .map_err(|error| said("the GPU's program", &error))?;
        let program = |(step, name, threads)| {
            let function = library
                .newFunctionWithName(&NSString::from_str(name))
                .ok_or_else(|| none(name))?;
            let pipeline = device
                .newComputePipelineStateWithFunction_error(&function)
                .map_err(|error| said(name, &error))?;
            if pipeline.threadExecutionWidth() != LANES {
                let why = format!("{name} needs {LANES} threads that run as one");
                return Err(Failed::new(why));
            }
            Ok(Program {
                step,
                threads,
                pipeline,
            })
        };
        Ok(Self {
            programs: NAMES.into_iter().map(program).collect::<Result<_, _>>()?,
            queue: device.newCommandQueue().ok_or_else(|| none("queue"))?,
            commands: RefCell::default(),
            device,
        })
    }

    /// Writes a step down. Those before it are done when it starts.
    fn put(&self, commands: &mut Commands, work: &Work<'_, Buffer>) -> Result<(), Failed> {
        let count = usize::try_from(work.count()).unwrap_or(usize::MAX);
        if count == 0 {
            return Ok(());
        }
        let program = self
            .programs
            .iter()
            .find(|program| program.step == work.step())
            .ok_or_else(|| none("such step"))?;
        let Program {
            threads, pipeline, ..
        } = program;
        let open = commands.open(&self.queue)?;
        let encoder = &open.encoder;
        encoder.setComputePipelineState(pipeline);
        for (at, buffer) in work.buffers().iter().enumerate() {
            if let Some(buffer) = buffer {
                // SAFETY: a step has so many buffers, and `Gpu` gives each step
                // those that it wants, as large as it wants them.
                unsafe { encoder.setBuffer_offset_atIndex(Some(&buffer.0), 0, at) }
            }
        }
        let numbers: NonNull<[u32; NUMBERS]> = NonNull::from(work.numbers());
        // SAFETY: it copies the numbers, of which there are so many.
        unsafe {
            encoder.setBytes_length_atIndex(
                numbers.cast::<c_void>(),
                size_of::<[u32; NUMBERS]>(),
                NUMBERS_AT,
            );
        }
        let all = match threads {
            Threads::One => count,
            Threads::Lanes => bytes(&[count, LANES])?,
        };
        let most = pipeline.maxTotalThreadsPerThreadgroup().min(GROUP);
        let group = most.saturating_sub(most.checked_rem(LANES).unwrap_or(0));
        let line = |width| MTLSize {
            width,
            height: 1,
            depth: 1,
        };
        encoder.dispatchThreads_threadsPerThreadgroup(line(all), line(group.min(all)));
        open.steps = open.steps.saturating_add(1);
        if open.steps >= TOGETHER {
            commands.send();
        }
        Ok(())
    }

    /// Waits until all steps are done.
    fn finish(&self) -> Result<(), Failed> {
        let mut commands = self.commands.borrow_mut();
        commands.send();
        for sent in mem::take(&mut commands.sent) {
            sent.waitUntilCompleted();
            if sent.status() != MTLCommandBufferStatus::Completed {
                let why = sent.error().map_or_else(
                    || Failed::new("the GPU stopped".to_owned()),
                    |error| said("the GPU", &error),
                );
                return Err(why);
            }
        }
        Ok(())
    }
}

impl Commands {
    fn open(&mut self, queue: &ProtocolObject<dyn MTLCommandQueue>) -> Result<&mut Open, Failed> {
        if self.open.is_none() {
            let commands = queue.commandBuffer().ok_or_else(|| none("commands"))?;
            let encoder = commands
                .computeCommandEncoder()
                .ok_or_else(|| none("encoder"))?;
            self.open = Some(Open {
                commands,
                encoder,
                steps: 0,
            });
        }
        self.open.as_mut().ok_or_else(|| none("commands"))
    }

    /// Lets the GPU start on what is written down.
    fn send(&mut self) {
        if let Some(Open {
            commands, encoder, ..
        }) = self.open.take()
        {
            encoder.endEncoding();
            commands.commit();
            self.sent.push(commands);
        }
    }
}

impl Drop for Commands {
    fn drop(&mut self) {
        // Metal stops the program when an encoder goes that did not end.
        if let Some(Open { encoder, .. }) = self.open.take() {
            encoder.endEncoding();
        }
    }
}

impl Device for Apple {
    type Buffer = Buffer;

    const BATCH: usize = 64;
    const DIGIT: usize = 2;
    const TIMES: &'static [Times] = &[
        Times::new(Step::Multiply4, 4, 3),
        Times::new(Step::Multiply2, 2, 2),
        Times::new(Step::Multiply1, 1, 1),
    ];

    fn room(&self, bytes: usize) -> Result<Buffer, Failed> {
        let buffer = self
            .device
            .newBufferWithLength_options(bytes.max(4), MTLResourceOptions::StorageModeShared)
            .ok_or_else(|| Failed::new(format!("the GPU has no {bytes} bytes left")))?;
        // SAFETY: it is that long, and nobody else has it yet.
        unsafe { buffer.contents().cast::<u8>().write_bytes(0, bytes) }
        Ok(Buffer(buffer))
    }

    fn digits(&self, planes: &[i8], cols: usize) -> Result<Buffer, Failed> {
        if !cols.is_multiple_of(4) {
            let why = format!("matrices of {cols} columns are not for Apple GPUs");
            return Err(Failed::new(why));
        }
        let buffer = self.room(planes.len())?;
        let to = buffer.0.contents().cast::<i8>();
        // SAFETY: both have so many bytes, and nobody else has the buffer yet.
        unsafe { to.copy_from_nonoverlapping(NonNull::from(planes).cast(), planes.len()) }
        Ok(buffer)
    }

    fn write(&self, to: &Buffer, words: &[u32]) -> Result<(), Failed> {
        let own = to.words(words.len())?;
        autoreleasepool(|_| self.finish())?;
        // SAFETY: both have so many words, and no step runs.
        unsafe { own.copy_from_nonoverlapping(NonNull::from(words).cast(), words.len()) }
        Ok(())
    }

    fn read(&self, from: &Buffer, count: usize) -> Result<Vec<u32>, Failed> {
        let own = from.words(count)?;
        autoreleasepool(|_| self.finish())?;
        // SAFETY: it has so many words, and no step runs.
        Ok(unsafe { slice::from_raw_parts(own.as_ptr(), count) }.to_vec())
    }

    fn run(&self, _rows: usize, steps: &[Work<'_, Buffer>]) -> Result<(), Failed> {
        let commands = &mut *self.commands.borrow_mut();
        autoreleasepool(|_| steps.iter().try_for_each(|work| self.put(commands, work)))
    }
}
