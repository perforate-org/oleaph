//! Writes that apply only while their runner owns the Plot.

use lenticel_core::{DraftArithError, Generation, JobId, PlotError};
use oleaph_client::{Error, Shards};
use oleaph_storage::{Abort, Answer, Bounds, Failure, Op, Script};

use crate::reached::Reached;

/// Fails the script it is in unless `key` holds `number` as it applies, or
/// `None` if no key can hold it. A key without a value holds zero.
pub(crate) fn only_if(key: Vec<u8>, number: u64) -> Option<Op> {
    let number = i64::try_from(number).ok()?;
    Some(Op::Add {
        key,
        by: 0,
        within: Bounds::new(number, number)?,
    })
}

/// That a job waits at a place of the mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stand {
    id: JobId,
    /// What holds the place while the job waits.
    key: Vec<u8>,
    place: u64,
}

impl Stand {
    /// The job `id` waits at `place`, as `key` says.
    pub(crate) const fn new(id: JobId, key: Vec<u8>, place: u64) -> Self {
        Self { id, key, place }
    }

    pub(crate) const fn id(&self) -> &JobId {
        &self.id
    }

    pub(crate) const fn place(&self) -> u64 {
        self.place
    }
}

/// The key that holds a Plot's generation, which every write checks.
#[derive(Debug)]
pub(crate) struct Fence<S> {
    reached: Reached<S>,
    key: Vec<u8>,
}

impl<S> Clone for Fence<S> {
    fn clone(&self) -> Self {
        Self {
            reached: self.reached.clone(),
            key: self.key.clone(),
        }
    }
}

impl<S: Shards + Send + 'static> Fence<S> {
    /// The generation `key` holds.
    pub(crate) const fn new(reached: Reached<S>, key: Vec<u8>) -> Self {
        Self { reached, key }
    }

    /// Runs `ops` as one script, only if `generation` owns the Plot as the
    /// shard applies it: what they answered.
    pub(crate) fn run(
        &self,
        generation: Generation,
        ops: Vec<Op>,
    ) -> Result<Vec<Answer>, PlotError> {
        self.run_for(generation, None, ops)
    }

    /// As [`Self::run`], and only while `stand`, if one is given, waits.
    pub(crate) fn run_for(
        &self,
        generation: Generation,
        stand: Option<&Stand>,
        ops: Vec<Op>,
    ) -> Result<Vec<Answer>, PlotError> {
        let fence =
            only_if(self.key.clone(), generation.get()).ok_or(PlotError::GenerationOverflow)?;
        let held = stand.map(|stand| only_if(stand.key.clone(), stand.place));
        let held = held.map(|held| held.ok_or(PlotError::GenerationOverflow));
        let guards = [Some(fence), held.transpose()?];
        let guarded = guards.iter().flatten().count();
        let script = guards
            .into_iter()
            .flatten()
            .chain(ops)
            .fold(Script::new(), Script::then);
        let failure = match self.reached.run(script) {
            Ok(answers) => return Ok(answers.into_iter().skip(guarded).collect()),
            Err(Error::Refused(Abort::Failed(failure))) => failure,
            Err(error) => return Err(failed(&error)),
        };
        Err(match failure {
            Failure::OutOfBounds(key) if key != self.key => {
                let id = stand.map(|stand| stand.id.clone());
                id.map_or_else(|| unexpected(&key), |id| PlotError::JobGone { id })
            }
            Failure::OutOfBounds(_) => PlotError::StaleGeneration {
                attempted: generation,
                current: self.current()?,
            },
            Failure::NotInteger(_) => PlotError::Arithmetic(DraftArithError::NotAnInteger),
            Failure::Overflow(_) => PlotError::Arithmetic(DraftArithError::Overflow),
            Failure::Taken(_) | Failure::NotANumber(_) | _ => failed(&failure),
        })
    }

    /// Checks that `attempted` owns the Plot.
    pub(crate) fn verify(&self, attempted: Generation) -> Result<(), PlotError> {
        let current = self.current()?;
        if current == Some(attempted) {
            Ok(())
        } else {
            Err(PlotError::StaleGeneration { attempted, current })
        }
    }

    /// The generation the shard's leader holds now.
    fn current(&self) -> Result<Option<Generation>, PlotError> {
        let held = self
            .reached
            .get(self.key.clone())
            .map_err(|error| failed(&error))?;
        held.map(|digits| {
            oleaph_storage::integer(&digits)
                .and_then(|number| u64::try_from(number).ok())
                .and_then(Generation::from_raw)
                .ok_or_else(|| unexpected(&digits))
        })
        .transpose()
    }
}

/// The store failed: `error`.
pub(crate) fn failed(error: &impl std::error::Error) -> PlotError {
    PlotError::Backend(error.to_string())
}

/// The shard holds or answered `what`, which this version never writes or
/// asks for.
pub(crate) fn unexpected(what: &impl std::fmt::Debug) -> PlotError {
    PlotError::Backend(format!("unexpected: {what:?}"))
}
