//! [`PlotStore`] over a shard.

use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

use lenticel_core::{
    Arrival, CursorAdvance, EffectRecord, EffectSlot, FencedCommand, FencedReply, Generation,
    InputPos, IntentOutcome, Job, JobError, JobId, JobState, Jobs, KeyExpiry, OpenedTurn,
    PlotError, PlotSnapshot, PlotStore, Reception, RecordedOutcome, SessionBootstrap, TurnCommit,
    TurnId, TurnOrigin, TurnTrigger, UpstreamCursor, WriteOp, WriteOpRef,
};
use oleaph_client::{Error, Shards};
use oleaph_http::Outside;
use oleaph_passes::Password;
use oleaph_shard::SpaceId;
use oleaph_storage::{
    Abort, Answer, AppName, Bounds, DaemonName, Deadline, Ends, Failure, Lives, Op, Script, When,
};
use tokio::runtime::Handle;

use crate::app::{Abroad, Calling, OleaphApp};
use crate::area::{Area, Redis};
use crate::claim::{Birth, Fence, OleaphLease, Stand, Tenant, failed, unexpected};
use crate::mail::{Home, OleaphMailbox, Running, Runs, Waiting};
use crate::names::{Names, Single, Slip};
use crate::owned::Owned;
use crate::reached::Reached;
use crate::value::{decoded, number};

/// Version of the keys and of the `postcard` encoding of their values.
const FORMAT: &[u8] = b"1";

/// How often a claim is sent before it fails: enough for a shard whose leader
/// died to elect another.
const CLAIMS: usize = 5;

/// A job that waits, where it does, and where its end is told.
type Offered = (Job, (Stand, Home));

/// Plot of one daemon in a space.
///
/// When a write may or may not have applied, as when no leader answered in
/// time, what the shard holds is unknown: every call until the next claim
/// then fails with [`PlotError::Backend`]. Reads change nothing, so one that
/// fails is only refused.
#[derive(Debug)]
pub struct OleaphPlot<S> {
    reached: Reached<S>,
    fence: Fence<S>,
    names: Names,
    owned: Option<Owned>,
    /// This runner, if only the holder of a lease may claim.
    tenant: Option<Tenant>,
    /// Told to the apps the program calls.
    birth: Birth,
    /// What sends the requests that those apps await, if anything does.
    outside: Option<Arc<Outside>>,
    /// Where the program finds a Redis server, if it is to have one.
    redis: Option<Redis<S>>,
    /// Told to those who carry its mails.
    runs: Runs,
}

impl<S: Shards + Send + 'static> OleaphPlot<S> {
    /// The Plot of `daemon` in `space`, which `shards` reach through
    /// tasks on `runtime`.
    ///
    /// Each call blocks its thread until the shard answered. The thread may
    /// be one of `runtime`'s if it has others to run the tasks meanwhile,
    /// never the only one.
    #[must_use]
    pub fn new(shards: Arc<S>, space: SpaceId, daemon: &DaemonName, runtime: Handle) -> Self {
        let names = Names::of(daemon);
        let reached = Reached::new(shards, space, runtime);
        Self {
            fence: Fence::new(reached.clone(), names.single(Single::Generation)),
            reached,
            names,
            owned: None,
            tenant: None,
            birth: Birth::default(),
            outside: None,
            redis: None,
            runs: Runs::default(),
        }
    }

    /// Serves the program at `listener` as a Redis server whose data the
    /// Plot holds, while the Plot is owned.
    ///
    /// What the program writes during a turn it sees at once, and the shard
    /// gets it as the turn ends, in the same change. So a turn that runs
    /// again finds everything as it was before, and the time as it was then:
    /// a key that expired since is still there if the turn had read it before
    /// it sent a request. Between turns each command is
    /// a change of its own. Other clients of the cluster may read the data,
    /// as Redis keys named `{<daemon>}:kv:<key>`, but if they write it, the
    /// program may overwrite what they wrote.
    ///
    /// Whoever shows `password` there acts as the program, and nobody else
    /// does: others on the machine may reach `listener` too.
    #[must_use]
    pub fn with_redis(mut self, listener: TcpListener, password: &Password) -> Self {
        self.redis = Some(Redis::new(listener, password));
        self
    }

    /// Has `outside` send the HTTP requests that the apps send, and await the
    /// answers to, as the program calls them. Without this such a call fails.
    #[must_use]
    pub fn sending(mut self, outside: Arc<Outside>) -> Self {
        self.outside = Some(outside);
        self
    }

    /// Lets this runner claim the Plot only while it holds `lease`, as the
    /// shard sees it when the claim applies.
    ///
    /// Without this a claim sent before the runner was cut off may apply long
    /// after, and stop the runner that has the lease by then.
    #[must_use]
    pub fn claimed_with(mut self, lease: &OleaphLease<S>) -> Self {
        self.tenant = Some(lease.tenant().clone());
        self
    }

    /// Where the daemon's secret is kept.
    pub(crate) fn secret_at(&self) -> (Arc<S>, SpaceId, Vec<u8>) {
        let (shards, space, _) = self.reached.clone().into_parts();
        (shards, space, self.names.single(Single::Secret))
    }

    /// `app` of the space, as the program may call it: each call it makes in
    /// a turn runs once, however often the turn starts over.
    #[must_use]
    pub fn app(&self, app: AppName) -> OleaphApp<S>
    where
        S: Sync,
    {
        OleaphApp::new(self.calling(), app, self.outside.clone())
    }

    /// `app` of the space `abroad`, as the program may call it: as
    /// [`OleaphPlot::app`] says.
    #[must_use]
    pub fn app_abroad(&self, abroad: &Abroad<S>, app: AppName) -> OleaphApp<S>
    where
        S: Sync,
    {
        OleaphApp::abroad(abroad, app, self.calling())
    }

    /// The daemon, as it calls apps.
    fn calling(&self) -> Calling<S> {
        let turns = self.names.single(Single::Position);
        Calling::new((self.reached.clone(), turns), &self.names, &self.birth)
    }

    /// Tells whether this runner runs the daemon, for a
    /// [`Fetcher`](crate::Fetcher).
    #[must_use]
    pub fn running(&self) -> Running {
        self.runs.running()
    }

    /// Tells those who carry the mails that a turn ended that `origin`
    /// started, if a mail did.
    fn told_of(&self, origin: TurnOrigin<'_>) {
        if origin.job().is_some() {
            self.runs.ended();
        }
    }

    /// Does `what` with the mailbox.
    fn mailbox<T: Send + 'static, F>(
        &self,
        what: impl FnOnce(OleaphMailbox<S>) -> F,
    ) -> Result<T, JobError>
    where
        F: Future<Output = Result<T, Error>> + Send + 'static,
    {
        let (shards, space, _) = self.reached.clone().into_parts();
        let mailbox = OleaphMailbox::of(shards, space, self.names.clone());
        let done = self.reached.wait(what(mailbox));
        done.map_err(|error| JobError::new(error.to_string()))
    }

    /// Raises the generation, and checks that this version can read the Plot.
    /// The first claim of all notes when it is.
    fn raise(&self) -> Result<Generation, PlotError> {
        let guards = match &self.tenant {
            Some(tenant) => vec![tenant.has_lease().ok_or_else(without_lease)?],
            None => Vec::new(),
        };
        let guarded = guards.len();
        let absent = |part, value| Op::Put {
            key: self.names.single(part),
            value,
            when: When::Absent,
            lives: Lives::Ending(Ends::Never),
        };
        let now = self.reached.now();
        let script = guards
            .into_iter()
            .fold(Script::new(), Script::then)
            .then(Op::Add {
                key: self.names.single(Single::Generation),
                by: 1,
                within: Bounds::ANY,
            })
            .then(absent(Single::Format, FORMAT.to_vec()))
            .then(absent(Single::Birth, Birth::encoded(now)));
        let answers = self.sent_again(&script).map_err(|error| {
            if let Error::Refused(Abort::Failed(Failure::Overflow(_))) = error {
                PlotError::GenerationOverflow
            } else if let Error::Refused(Abort::Failed(Failure::OutOfBounds(_))) = error {
                // Only the guard has bounds.
                without_lease()
            } else {
                failed(&error)
            }
        })?;
        let Some(
            [
                Answer::Integer(raised),
                Answer::Value(format),
                Answer::Value(birth),
            ],
        ) = answers.get(guarded..)
        else {
            return Err(unexpected(&answers));
        };
        if let Some(format) = format.as_deref().filter(|format| *format != FORMAT) {
            return Err(PlotError::Backend(format!(
                "the Plot has format {}, this version reads {}",
                String::from_utf8_lossy(format),
                String::from_utf8_lossy(FORMAT),
            )));
        }
        self.birth.learn(birth.as_deref(), now)?;
        // No later claim gets the same generation, whatever a power loss
        // takes back.
        let (reached, key) = (self.reached.clone(), self.names.single(Single::Generation));
        let firm = self.reached.wait(async move { reached.firm(&key).await });
        firm.map_err(|error| failed(&error))?;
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
        self.change_for(generation, None, decide)
    }

    /// As [`Self::change`], and only while the job waits, if one is given.
    fn change_for<T>(
        &mut self,
        generation: Generation,
        job: Option<&JobId>,
        decide: impl FnOnce(&mut Owned) -> Result<(T, Vec<Op>), PlotError>,
    ) -> Result<T, PlotError> {
        let mut owned = self.owned.take().ok_or_else(not_owned)?;
        let stand = match job {
            Some(id) => owned.stand(id, || self.waiting_job(id))?,
            None => None,
        };
        // A job that is gone leaves the state as it was.
        let before = job.map(|id| (id, owned.clone()));
        let (answer, ops) = match (decide(&mut owned), &before) {
            (Ok(_), Some((id, before))) if stand.is_none() => {
                owned = before.clone();
                let id = (*id).clone();
                (Err(PlotError::JobGone { id }), Vec::new())
            }
            (Ok((answer, ops)), _) => (Ok(answer), ops),
            (Err(refusal), _) => (Err(refusal), Vec::new()),
        };
        let done = if ops.is_empty() {
            self.fence.verify(generation)
        } else {
            let ran = self.fence.run_for(generation, stand.as_ref(), ops);
            ran.map(drop)
        };
        if !matches!(done, Ok(()) | Err(PlotError::JobGone { .. })) {
            self.runs.stopped();
        }
        // After a failure the state and the shard may differ.
        if !matches!(done, Err(PlotError::Backend(_))) {
            let gone = matches!(done, Err(PlotError::JobGone { .. }));
            let before = before.filter(|_before| gone).map(|(_, before)| before);
            self.owned = Some(before.unwrap_or(owned));
        }
        done.and(answer)
    }

    /// Where the job `id` waits, if it does, and where its end is told.
    fn waiting_job(&self, id: &JobId) -> Result<Option<(Stand, Home)>, PlotError> {
        Ok(self.waiting(id)?.map(|(_, offered)| offered))
    }

    /// The job that waits at `place`, as `held` says.
    fn offered(&self, place: u64, held: &[u8]) -> Result<Offered, PlotError> {
        let (job, home) = decoded::<Waiting>(held)?.into_parts();
        let key = self.names.mailbox(Slip::Place(job.id().as_bytes()));
        let stand = Stand::new(job.id().clone(), key, place);
        Ok((job, (stand, home)))
    }

    /// The job `id`, if it waits.
    fn waiting(&self, id: &JobId) -> Result<Option<Offered>, PlotError> {
        let place = self.names.mailbox(Slip::Place(id.as_bytes()));
        let Some(place) = self.held(place)? else {
            return Ok(None);
        };
        let place = number(&place)?;
        let held = self.held(self.names.mailbox(Slip::Waiting(place)))?;
        held.map(|held| self.offered(place, &held)).transpose()
    }

    /// The job that waits longest, if any waits.
    fn oldest_job(&self) -> Result<Option<Offered>, PlotError> {
        let waiting = self.names.waiting();
        let waiting = waiting.ok_or_else(|| unexpected(&self.names))?;
        let first = self
            .reached
            .first(waiting)
            .map_err(|error| failed(&error))?;
        let Some((key, held)) = first else {
            return Ok(None);
        };
        let place = self.names.place(&key).ok_or_else(|| unexpected(&key))?;
        self.offered(place, &held).map(Some)
    }

    fn held(&self, key: Vec<u8>) -> Result<Option<Vec<u8>>, PlotError> {
        self.reached.get(key).map_err(|error| failed(&error))
    }

    /// The data the program reaches as a Redis client, if it does.
    fn area(&self) -> Option<Area<S>> {
        self.redis.as_ref()?.area().cloned()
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
        self.runs.stopped();
        if let Some(redis) = &mut self.redis {
            redis.stop();
        }
        let generation = self.raise()?;
        let span = self.names.span().ok_or_else(|| unexpected(&self.names))?;
        // The shard applied the raise, so this reads all that earlier owners wrote.
        let entries = self.reached.range(span).map_err(|error| failed(&error))?;
        let (owned, snapshot) = Owned::read(self.names.clone(), generation, entries)?;
        if let Some(redis) = &mut self.redis {
            redis.start(Area::new(
                self.reached.clone(),
                self.fence.clone(),
                generation,
                &self.names,
            ))?;
        }
        self.owned = Some(owned);
        self.runs.began();
        Ok(snapshot)
    }

    fn verify_generation(&self, generation: Generation) -> Result<(), PlotError> {
        let _owned = self.owned.as_ref().ok_or_else(not_owned)?;
        if let Some(area) = self.area() {
            area.sound()?;
        }
        self.fence.verify(generation)
    }

    fn next_job(&mut self, generation: Generation) -> Result<Option<Job>, PlotError> {
        // One that an earlier container did not finish is the oldest: it was
        // when it began, and later ones wait at greater places.
        let (job, offered) = self.oldest_job()?.unzip();
        self.change(generation, |owned| {
            Ok((job, owned.offer(generation, offered)?))
        })
    }

    fn open_turn(
        &mut self,
        generation: Generation,
        expected_pos: InputPos,
        trigger: TurnTrigger,
    ) -> Result<OpenedTurn, PlotError> {
        let area = self.area();
        let now = self.reached.now();
        let job = match &trigger {
            TurnTrigger::Job(id) => Some(id.clone()),
            TurnTrigger::Upstream(_) | TurnTrigger::Internal(_) | _ => None,
        };
        let (opened, first) = self.change_for(generation, job.as_ref(), |owned| {
            let opened = owned.state().open_turn(generation, expected_pos, trigger)?;
            let mut ops = match opened.abandoned() {
                Some(_) => owned.ended()?,
                None => owned.moved()?,
            };
            let first = match &area {
                Some(_) => {
                    let (first, began) = owned.first_run(now)?;
                    ops.extend(began);
                    Some(first)
                }
                None => None,
            };
            Ok(((opened, first), ops))
        })?;
        if let Some((area, first)) = area.zip(first) {
            area.open(now, first);
        }
        Ok(opened)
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

    fn receive(
        &mut self,
        generation: Generation,
        arrival: &Arrival,
    ) -> Result<Reception, PlotError> {
        self.change(generation, |owned| {
            let receipt = owned.state().receive(generation, arrival)?;
            let ops = match receipt.reception() {
                Reception::New => owned.arrived(arrival, receipt.forgotten())?,
                Reception::Known | _ => Vec::new(),
            };
            Ok((receipt.reception(), ops))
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
        let area = self.area();
        self.change(generation, |owned| {
            let outcome = owned.state().record_intent(generation, slot.clone())?;
            if outcome != IntentOutcome::RecordedNew {
                return Ok((outcome, Vec::new()));
            }
            let mut ops = owned.effect(&slot, &EffectRecord::InFlight)?;
            // The request may depend on them, and is sent when they are kept.
            let seen = area.map(|area| area.newly_seen());
            ops.extend(owned.saw(seen.unwrap_or_default())?);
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
        let area = self.area();
        let end = |drafted: Vec<Op>| {
            let origin = commit.origin();
            self.change_for(commit.generation(), origin.job(), |owned| {
                owned.state().commit_turn(commit)?;
                let mut ops = owned.ended()?;
                ops.extend(owned.done(origin)?);
                ops.extend(stored);
                ops.extend(drafted);
                Ok(((), ops))
            })
        };
        match area {
            Some(area) => area.end(end),
            None => end(Vec::new()),
        }?;
        self.told_of(commit.origin());
        Ok(())
    }

    fn skip_poison_turn(
        &mut self,
        generation: Generation,
        turn: TurnId,
        advance: CursorAdvance,
        origin: TurnOrigin<'_>,
    ) -> Result<(), PlotError> {
        self.change_for(generation, origin.job(), |owned| {
            owned
                .state()
                .skip_poison_turn(generation, turn, advance, origin)?;
            let mut ops = owned.ended()?;
            ops.extend(owned.done(origin)?);
            Ok(((), ops))
        })?;
        if let Some(area) = self.area() {
            area.forget();
        }
        self.told_of(origin);
        Ok(())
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
                self.fence.verify(generation)?;
                return Err(PlotError::UnsupportedNativeCommand {
                    protocol: protocol.clone(),
                });
            }
            FencedCommand::Write(_) | _ => return Err(unexpected(command)),
        };
        let answers = self.fence.run(generation, vec![op])?;
        match (command, answers.as_slice()) {
            (FencedCommand::AddI64 { .. }, [Answer::Integer(sum)]) => {
                Ok(FencedReply::Integer(*sum))
            }
            (FencedCommand::Write(_), [Answer::Value(_)]) => Ok(FencedReply::Applied),
            _ => Err(unexpected(&answers)),
        }
    }
}

/// Whoever leaves a job here needs no runner, and leaves it as
/// [`OleaphMailbox`] would, but by any name.
impl<S: Shards + Send + Sync + 'static> Jobs for OleaphPlot<S> {
    fn leave_job(&mut self, job: &Job) -> Result<JobState, JobError> {
        let job = job.clone();
        self.mailbox(|mailbox| async move { mailbox.leave(&job).await })
    }

    fn job(&mut self, id: &JobId) -> Result<Option<JobState>, JobError> {
        let id = id.clone();
        self.mailbox(|mailbox| async move { mailbox.find(&id).await })
    }

    fn forget_job(&mut self, id: &JobId) -> Result<Option<JobState>, JobError> {
        let id = id.clone();
        self.mailbox(|mailbox| async move { mailbox.remove(&id).await })
    }
}

fn lives(expiry: KeyExpiry) -> Result<Lives, PlotError> {
    Ok(match expiry {
        KeyExpiry::Persistent => Lives::Ending(Ends::Never),
        KeyExpiry::PreserveExisting => Lives::AsBefore,
        KeyExpiry::AfterMs(millis) => Lives::Ending(Ends::After(Duration::from_millis(millis))),
        KeyExpiry::AtUnixMs(at) => Lives::Ending(Ends::At(Deadline::from_millis(at))),
        _ => return Err(unexpected(&expiry)),
    })
}

fn without_lease() -> PlotError {
    PlotError::Backend("this runner does not hold the lease".to_owned())
}

fn not_owned() -> PlotError {
    PlotError::Backend("not claimed, or it is unknown what the last write did".to_owned())
}
