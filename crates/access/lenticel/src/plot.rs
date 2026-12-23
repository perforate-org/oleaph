//! [`PlotStore`] over a shard.

use std::sync::Arc;

use lenticel_core::{
    Arrival, CursorAdvance, DraftArithError, EffectRecord, EffectSlot, FencedCommand, FencedReply,
    Generation, InputPos, IntentOutcome, KeyExpiry, OpenedTurn, PlotError, PlotSnapshot, PlotStore,
    Reception, RecordedOutcome, SessionBootstrap, TurnCommit, TurnId, TurnOrigin, TurnTrigger,
    UpstreamCursor, WriteOp, WriteOpRef,
};
use oleaph_client::{Error, Shards};
use oleaph_shard::NamespaceId;
use oleaph_storage::{Abort, Answer, Bounds, Deadline, Ends, Failure, Lives, Op, Script, When};
use tokio::runtime::Handle;

use crate::names::{Names, Single, WorkerName};
use crate::owned::Owned;
use crate::reached::Reached;

/// Version of the keys and of the `postcard` encoding of their values.
const FORMAT: &[u8] = b"1";

/// How often a claim is sent before it fails: enough for a shard whose leader
/// died to elect another.
const CLAIMS: usize = 5;

/// Plot of one worker in a namespace.
///
/// When a write may or may not have applied, as when no leader answered in
/// time, what the shard holds is unknown: every call until the next claim
/// then fails with [`PlotError::Backend`]. Reads change nothing, so one that
/// fails is only refused.
#[derive(Debug)]
pub struct OleaphPlot<S> {
    reached: Reached<S>,
    names: Names,
    owned: Option<Owned>,
}

impl<S: Shards + Send + 'static> OleaphPlot<S> {
    /// The Plot of `worker` in `namespace`, which `shards` reach through
    /// tasks on `runtime`.
    ///
    /// Each call blocks its thread until the shard answered. The thread may
    /// be one of `runtime`'s if it has others to run the tasks meanwhile,
    /// never the only one.
    #[must_use]
    pub fn new(
        shards: Arc<S>,
        namespace: NamespaceId,
        worker: &WorkerName,
        runtime: Handle,
    ) -> Self {
        Self {
            reached: Reached::new(shards, namespace, runtime),
            names: Names::of(worker),
            owned: None,
        }
    }

    /// Raises the generation, and checks that this version can read the Plot.
    fn raise(&self) -> Result<Generation, PlotError> {
        let script = Script::new()
            .then(Op::Add {
                key: self.names.single(Single::Generation),
                by: 1,
                within: Bounds::ANY,
            })
            .then(Op::Put {
                key: self.names.single(Single::Format),
                value: FORMAT.to_vec(),
                when: When::Absent,
                lives: Lives::Ending(Ends::Never),
            });
        let answers = self.sent_again(&script).map_err(|error| {
            if matches!(error, Error::Refused(Abort::Failed(Failure::Overflow(_)))) {
                PlotError::GenerationOverflow
            } else {
                failed(&error)
            }
        })?;
        let [Answer::Integer(raised), Answer::Value(format)] = answers.as_slice() else {
            return Err(unexpected(&answers));
        };
        if let Some(format) = format.as_deref().filter(|format| *format != FORMAT) {
            return Err(PlotError::Backend(format!(
                "the Plot has format {}, this version reads {}",
                String::from_utf8_lossy(format),
                String::from_utf8_lossy(FORMAT),
            )));
        }
        u64::try_from(*raised)
            .ok()
            .and_then(Generation::from_raw)
            .ok_or_else(|| unexpected(&answers))
    }

    /// Runs the script of a claim, again if no answer says whether it
    /// applied: one that did only skips a generation.
    fn sent_again(&self, script: &Script) -> Result<Vec<Answer>, Error> {
        let mut sent = (0..CLAIMS).map(|_| self.reached.run(script.clone()));
        let answered = sent.find(|ran| !matches!(ran, Err(Error::Uncertain | Error::Unanswered)));
        answered.unwrap_or(Err(Error::Uncertain))
    }

    /// Decides a change on the state, then writes it, or only checks the
    /// fence if there is nothing to write.
    fn change<T>(
        &mut self,
        generation: Generation,
        decide: impl FnOnce(&mut Owned) -> Result<(T, Vec<Op>), PlotError>,
    ) -> Result<T, PlotError> {
        let mut owned = self.owned.take().ok_or_else(not_owned)?;
        let (answer, ops) = match decide(&mut owned) {
            Ok((answer, ops)) => (Ok(answer), ops),
            Err(refusal) => (Err(refusal), Vec::new()),
        };
        let done = if ops.is_empty() {
            self.verify(generation)
        } else {
            self.fenced(generation, ops).map(drop)
        };
        // After a failure the state and the shard may differ.
        if !matches!(done, Err(PlotError::Backend(_))) {
            self.owned = Some(owned);
        }
        done.and(answer)
    }

    /// Runs `ops` as one script, only if `generation` owns the Plot as the
    /// shard applies it: what they answered.
    fn fenced(&self, generation: Generation, ops: Vec<Op>) -> Result<Vec<Answer>, PlotError> {
        let key = self.names.single(Single::Generation);
        let owner = i64::try_from(generation.get()).map_err(|_| PlotError::GenerationOverflow)?;
        let fence = Op::Add {
            key: key.clone(),
            by: 0,
            within: Bounds::new(owner, owner).ok_or(PlotError::GenerationOverflow)?,
        };
        let script = ops
            .into_iter()
            .fold(Script::new().then(fence), Script::then);
        let failure = match self.reached.run(script) {
            Ok(answers) => return Ok(answers.into_iter().skip(1).collect()),
            Err(Error::Refused(Abort::Failed(failure))) => failure,
            Err(error) => return Err(failed(&error)),
        };
        Err(match failure {
            Failure::OutOfBounds(at) if at == key => PlotError::StaleGeneration {
                attempted: generation,
                current: self.current()?,
            },
            Failure::NotInteger(_) => PlotError::Arithmetic(DraftArithError::NotAnInteger),
            Failure::Overflow(_) => PlotError::Arithmetic(DraftArithError::Overflow),
            Failure::OutOfBounds(_) | Failure::Taken(_) | Failure::NotANumber(_) | _ => {
                failed(&failure)
            }
        })
    }

    fn verify(&self, attempted: Generation) -> Result<(), PlotError> {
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
            .get(self.names.single(Single::Generation))
            .map_err(|error| failed(&error))?;
        held.map(|digits| {
            oleaph_storage::integer(&digits)
                .and_then(|number| u64::try_from(number).ok())
                .and_then(Generation::from_raw)
                .ok_or_else(|| unexpected(&digits))
        })
        .transpose()
    }

    /// Writes `op` to what the program stored.
    fn stored(&self, op: WriteOpRef<'_>) -> Result<Op, PlotError> {
        match op {
            WriteOpRef::Put { key, value, expiry } => Ok(Op::Put {
                key: self.names.data(key),
                value: value.to_vec(),
                when: When::Always,
                lives: lives(expiry)?,
            }),
            WriteOpRef::Delete { key } => Ok(Op::Take {
                key: self.names.data(key),
            }),
            _ => Err(unexpected(&op)),
        }
    }
}

impl<S: Shards + Send + 'static> PlotStore for OleaphPlot<S> {
    fn claim(&mut self) -> Result<PlotSnapshot, PlotError> {
        self.owned = None;
        let generation = self.raise()?;
        let span = self.names.span().ok_or_else(|| unexpected(&self.names))?;
        // The shard applied the raise, so this reads all that earlier owners wrote.
        let entries = self.reached.range(span).map_err(|error| failed(&error))?;
        let (owned, snapshot) = Owned::read(self.names.clone(), generation, entries)?;
        self.owned = Some(owned);
        Ok(snapshot)
    }

    fn verify_generation(&self, generation: Generation) -> Result<(), PlotError> {
        let _owned = self.owned.as_ref().ok_or_else(not_owned)?;
        self.verify(generation)
    }

    fn open_turn(
        &mut self,
        generation: Generation,
        expected_pos: InputPos,
        trigger: TurnTrigger,
    ) -> Result<OpenedTurn, PlotError> {
        self.change(generation, |owned| {
            let opened = owned.state().open_turn(generation, expected_pos, trigger)?;
            let ops = match opened.abandoned() {
                Some(_) => owned.ended()?,
                None => owned.moved()?,
            };
            Ok((opened, ops))
        })
    }

    fn save_session_bootstrap(
        &mut self,
        generation: Generation,
        bootstrap: &SessionBootstrap,
    ) -> Result<(), PlotError> {
        self.change(generation, |owned| {
            owned
                .state()
                .save_session_bootstrap(generation, bootstrap)?;
            Ok(((), owned.session(bootstrap)?))
        })
    }

    fn receive(&mut self, generation: Generation, arrival: &Arrival) -> Result<(), PlotError> {
        self.change(generation, |owned| {
            let ops = match owned.state().receive(generation, arrival)? {
                Reception::New => owned.arrived(arrival)?,
                Reception::Known | _ => Vec::new(),
            };
            Ok(((), ops))
        })
    }

    fn advance_level0_cursor(
        &mut self,
        generation: Generation,
        advance: CursorAdvance,
        cursor: &UpstreamCursor,
    ) -> Result<(), PlotError> {
        self.change(generation, |owned| {
            owned
                .state()
                .advance_level0_cursor(generation, advance, cursor)?;
            Ok(((), owned.ended()?))
        })
    }

    fn read(&self, key: &[u8]) -> Result<Option<Vec<u8>>, PlotError> {
        self.reached
            .get(self.names.data(key))
            .map_err(|error| failed(&error))
    }

    fn record_intent(
        &mut self,
        generation: Generation,
        slot: EffectSlot,
    ) -> Result<IntentOutcome, PlotError> {
        self.change(generation, |owned| {
            let outcome = owned.state().record_intent(generation, slot.clone())?;
            let ops = if outcome == IntentOutcome::RecordedNew {
                owned.effect(&slot, &EffectRecord::InFlight)?
            } else {
                Vec::new()
            };
            Ok((outcome, ops))
        })
    }

    fn prepare_ambiguous_retry(
        &mut self,
        generation: Generation,
        slot: &EffectSlot,
    ) -> Result<(), PlotError> {
        self.change(generation, |owned| {
            owned.state().prepare_ambiguous_retry(generation, slot)?;
            Ok(((), Vec::new()))
        })
    }

    fn record_outcome(
        &mut self,
        generation: Generation,
        slot: &EffectSlot,
        outcome: RecordedOutcome,
    ) -> Result<(), PlotError> {
        self.change(generation, |owned| {
            owned
                .state()
                .record_outcome(generation, slot, outcome.clone())?;
            let ops = owned.effect(slot, &EffectRecord::Completed { outcome })?;
            Ok(((), ops))
        })
    }

    fn commit_turn(&mut self, commit: &TurnCommit<'_>) -> Result<(), PlotError> {
        let stored = commit.draft().ops().map(|op| self.stored(op));
        let stored = stored.collect::<Result<Vec<_>, _>>()?;
        self.change(commit.generation(), |owned| {
            owned.state().commit_turn(commit)?;
            let mut ops = owned.ended()?;
            ops.extend(stored);
            Ok(((), ops))
        })
    }

    fn skip_poison_turn(
        &mut self,
        generation: Generation,
        turn: TurnId,
        advance: CursorAdvance,
        origin: TurnOrigin<'_>,
    ) -> Result<(), PlotError> {
        self.change(generation, |owned| {
            owned
                .state()
                .skip_poison_turn(generation, turn, advance, origin)?;
            Ok(((), owned.ended()?))
        })
    }

    fn execute_fenced(
        &mut self,
        generation: Generation,
        command: &FencedCommand,
    ) -> Result<FencedReply, PlotError> {
        let op = match command {
            FencedCommand::Write(WriteOp::Put { key, value, expiry }) => {
                self.stored(WriteOpRef::Put {
                    key,
                    value,
                    expiry: *expiry,
                })?
            }
            FencedCommand::Write(WriteOp::Delete { key }) => {
                self.stored(WriteOpRef::Delete { key })?
            }
            FencedCommand::AddI64 { key, delta } => Op::Add {
                key: self.names.data(key),
                by: *delta,
                within: Bounds::ANY,
            },
            FencedCommand::Native { protocol, .. } => {
                self.verify(generation)?;
                return Err(PlotError::UnsupportedNativeCommand {
                    protocol: protocol.clone(),
                });
            }
            FencedCommand::Write(_) | _ => return Err(unexpected(command)),
        };
        let answers = self.fenced(generation, vec![op])?;
        match (command, answers.as_slice()) {
            (FencedCommand::AddI64 { .. }, [Answer::Integer(sum)]) => {
                Ok(FencedReply::Integer(*sum))
            }
            (FencedCommand::Write(_), [Answer::Value(_)]) => Ok(FencedReply::Applied),
            _ => Err(unexpected(&answers)),
        }
    }
}

fn lives(expiry: KeyExpiry) -> Result<Lives, PlotError> {
    Ok(match expiry {
        KeyExpiry::Persistent => Lives::Ending(Ends::Never),
        KeyExpiry::PreserveExisting => Lives::AsBefore,
        KeyExpiry::AfterMs(millis) => Lives::Ending(Ends::After(millis)),
        KeyExpiry::AtUnixMs(at) => Lives::Ending(Ends::At(Deadline::new(at))),
        _ => return Err(unexpected(&expiry)),
    })
}

fn not_owned() -> PlotError {
    PlotError::Backend("not claimed, or it is unknown what the last write did".to_owned())
}

fn failed(error: &impl std::error::Error) -> PlotError {
    PlotError::Backend(error.to_string())
}

fn unexpected(what: &impl std::fmt::Debug) -> PlotError {
    PlotError::Backend(format!("unexpected: {what:?}"))
}
