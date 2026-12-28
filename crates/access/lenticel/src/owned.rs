//! A Plot as its owner holds it, and what each change of it writes.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use lenticel_core::{
    Arrival, EffectRecord, EffectSlot, Generation, Identity, InputPos, JobId, KnownEvent, OpenTurn,
    PlotError, PlotSnapshot, PlotState, ReceivedEvent, SessionBootstrap, TurnOrigin,
    UpstreamCursor,
};
use oleaph_storage::{Deadline, Ends, KeyValue, Lives, Op, When};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::guard::Stand;
use crate::mailbox::ended;
use crate::names::{Names, Part, Single};

/// What a turn that runs again must find as its first run did, though time
/// went on.
#[derive(Debug, Clone)]
pub(crate) struct FirstRun {
    began: Deadline,
    /// Values with a deadline that it read before it sent a request.
    seen: Seen,
}

/// Values by the keys of the shard, and when they expire.
pub(crate) type Seen = BTreeMap<Vec<u8>, (Vec<u8>, Deadline)>;

impl FirstRun {
    pub(crate) fn into_parts(self) -> (Deadline, Seen) {
        (self.began, self.seen)
    }
}

/// The state since the last claim, equal to what the shard holds, and the
/// keys that hold it.
#[derive(Debug, Clone)]
pub(crate) struct Owned {
    state: PlotState,
    names: Names,
    /// Keys that go when the open turn ends.
    passing: BTreeSet<Vec<u8>>,
    /// The first run of the open turn, if it is known.
    first: Option<FirstRun>,
    /// Places of the events that wait, oldest first.
    places: VecDeque<u64>,
    /// Where the job of the next turn waits, and the key whose shard is told
    /// of its end.
    stand: Option<(Stand, Vec<u8>)>,
}

impl Owned {
    /// The Plot that `entries` hold, read once `generation` was raised.
    pub(crate) fn read(
        names: Names,
        generation: Generation,
        entries: Vec<KeyValue>,
    ) -> Result<(Self, PlotSnapshot), PlotError> {
        let mut found = Found::default();
        for (key, value) in entries {
            match names.part(&key) {
                Some(part) => found.take(part, key, &value)?,
                None => return Err(damaged("a key of an unknown kind")),
            }
        }
        if found.generation != Some(generation) {
            return Err(PlotError::StaleGeneration {
                attempted: generation,
                current: found.generation,
            });
        }
        found.known.sort_unstable();
        let (places, inbox) = found.inbox.into_iter().unzip();
        let snapshot = PlotSnapshot::new(generation, found.position, found.open_turn)
            .with_session_state(found.session, found.cursor)
            .with_inbox(inbox)
            .with_known(found.known);
        let owned = Self {
            state: PlotState::claimed(snapshot.clone(), found.journal),
            names,
            passing: found.passing,
            first: found.began.map(|began| FirstRun {
                began,
                seen: found.seen,
            }),
            places,
            stand: None,
        };
        Ok((owned, snapshot))
    }

    pub(crate) const fn state(&mut self) -> &mut PlotState {
        &mut self.state
    }

    /// Writes the position, the open turn and the cursor.
    pub(crate) fn moved(&self) -> Result<Vec<Op>, PlotError> {
        let position = self.state.input_pos().get().to_string();
        Ok(vec![
            put(self.single(Single::Position), position.into_bytes()),
            self.optional(Single::OpenTurn, self.state.open_turn_record())?,
            self.optional(Single::Cursor, self.state.upstream_cursor())?,
        ])
    }

    /// As [`Self::moved`], when a turn ended: forgets its requests, its
    /// first run, and the events that no longer wait.
    pub(crate) fn ended(&mut self) -> Result<Vec<Op>, PlotError> {
        let mut ops = self.moved()?;
        let finished = self.places.len().saturating_sub(self.state.inbox().len());
        let events = self.places.drain(..finished);
        let events = events.map(|place| self.names.event(place));
        let keys = events.chain(std::mem::take(&mut self.passing));
        ops.extend(keys.map(|key| Op::Take { key }));
        self.first = None;
        Ok(ops)
    }

    /// Notes the job that is handed out, if any, with the key whose shard is
    /// told of its end.
    pub(crate) fn offer(
        &mut self,
        generation: Generation,
        job: Option<(Stand, Vec<u8>)>,
    ) -> Result<Vec<Op>, PlotError> {
        let id = job.as_ref().map(|(stand, _)| stand.id().clone());
        let discarded = self.state.offer_job(generation, id.as_ref())?;
        self.stand = job;
        discarded.map_or_else(|| Ok(Vec::new()), |_turn| self.ended())
    }

    /// Where the job `id` waits, if that is known, or else as `find` says.
    pub(crate) fn stand(
        &mut self,
        id: &JobId,
        find: impl FnOnce() -> Result<Option<(Stand, Vec<u8>)>, PlotError>,
    ) -> Result<Option<Stand>, PlotError> {
        if self
            .stand
            .as_ref()
            .is_none_or(|(stand, _)| stand.id() != id)
        {
            self.stand = find()?;
        }
        Ok(self.stand.as_ref().map(|(stand, _)| stand.clone()))
    }

    /// Replaces the job that a turn did, if it did one, by how it ended.
    pub(crate) fn done(&self, origin: TurnOrigin<'_>) -> Result<Vec<Op>, PlotError> {
        let (TurnOrigin::Job(id, end), Some((stand, home))) = (origin, &self.stand) else {
            return Ok(Vec::new());
        };
        ended(&self.names, (id, stand.place()), end, home.clone())
            .map_err(|error| PlotError::Backend(error.to_string()))
    }

    /// The first run of the open turn, which is the one that starts `now` if
    /// there was none before.
    pub(crate) fn first_run(&mut self, now: Deadline) -> Result<(FirstRun, Vec<Op>), PlotError> {
        if let Some(first) = &self.first {
            return Ok((first.clone(), Vec::new()));
        }
        let first = FirstRun {
            began: now,
            seen: Seen::new(),
        };
        self.first = Some(first.clone());
        let key = self.single(Single::Began);
        let _new = self.passing.insert(key.clone());
        Ok((first, vec![put(key, encoded(&now.millis())?)]))
    }

    /// Keeps what the open turn read, for when it runs again.
    pub(crate) fn saw(&mut self, seen: Seen) -> Result<Vec<Op>, PlotError> {
        let mut ops = Vec::new();
        for (key, (value, deadline)) in seen {
            let at = self.names.seen(&key);
            let _new = self.passing.insert(at.clone());
            ops.push(put(at, encoded(&(key, value, deadline.millis()))?));
        }
        Ok(ops)
    }

    pub(crate) fn session(&self, session: &SessionBootstrap) -> Result<Vec<Op>, PlotError> {
        let value = encoded(session)?;
        Ok(vec![put(self.single(Single::Session), value)])
    }

    /// Writes the cursor of `arrival`, the event if it is one, and by what to
    /// recognize it, in place of those `forgotten`.
    pub(crate) fn arrived(
        &mut self,
        arrival: &Arrival,
        forgotten: &[KnownEvent],
    ) -> Result<Vec<Op>, PlotError> {
        let cursor = encoded(arrival.cursor())?;
        let mut ops = vec![put(self.single(Single::Cursor), cursor)];
        let gone = forgotten.iter().map(|event| Op::Take {
            key: self.names.known(event.digest()),
        });
        ops.extend(gone);
        if let Some(event) = arrival.identity().map(Identity::known) {
            let key = self.names.known(event.digest());
            ops.push(put(key, encoded(&event.until_ms())?));
        }
        let Some(event) = arrival.event() else {
            return Ok(ops);
        };
        let place = match self.places.back() {
            Some(last) => last.checked_add(1).ok_or(PlotError::GenerationOverflow)?,
            None => 0,
        };
        self.places.push_back(place);
        ops.push(put(self.names.event(place), encoded(event)?));
        Ok(ops)
    }

    pub(crate) fn effect(
        &mut self,
        slot: &EffectSlot,
        record: &EffectRecord,
    ) -> Result<Vec<Op>, PlotError> {
        let key = self.names.effect(&encoded(slot)?);
        let _known = self.passing.insert(key.clone());
        Ok(vec![put(key, encoded(&(slot, record))?)])
    }

    fn single(&self, part: Single) -> Vec<u8> {
        self.names.single(part)
    }

    /// Writes `value`, or removes the one there was.
    fn optional<T: Serialize>(&self, part: Single, value: Option<&T>) -> Result<Op, PlotError> {
        let key = self.single(part);
        Ok(match value {
            Some(value) => put(key, encoded(value)?),
            None => Op::Take { key },
        })
    }
}

/// What the entries of a Plot hold.
#[derive(Debug, Default)]
struct Found {
    generation: Option<Generation>,
    position: InputPos,
    open_turn: Option<OpenTurn>,
    cursor: Option<UpstreamCursor>,
    session: Option<SessionBootstrap>,
    /// By place, so oldest first.
    inbox: BTreeMap<u64, ReceivedEvent>,
    journal: BTreeMap<EffectSlot, EffectRecord>,
    began: Option<Deadline>,
    seen: Seen,
    known: Vec<KnownEvent>,
    passing: BTreeSet<Vec<u8>>,
}

impl Found {
    fn take(&mut self, part: Part, key: Vec<u8>, value: &[u8]) -> Result<(), PlotError> {
        match part {
            // The claim checked the format, and the lease is no part of the state.
            Part::Single(Single::Format | Single::Lease | Single::Birth | Single::Secret) => {}
            Part::Single(Single::Generation) => {
                self.generation = Generation::from_raw(number(value)?);
            }
            Part::Single(Single::Position) => self.position = InputPos::new(number(value)?),
            Part::Single(Single::OpenTurn) => self.open_turn = Some(decoded(value)?),
            Part::Single(Single::Cursor) => self.cursor = Some(decoded(value)?),
            Part::Single(Single::Session) => self.session = Some(decoded(value)?),
            Part::Single(Single::Began) => {
                self.began = Some(Deadline::from_millis(decoded(value)?));
                let _new = self.passing.insert(key);
            }
            Part::Seen => {
                let (seen, value, deadline) = decoded(value)?;
                let _none = self
                    .seen
                    .insert(seen, (value, Deadline::from_millis(deadline)));
                let _new = self.passing.insert(key);
            }
            Part::Known(digest) => {
                self.known.push(KnownEvent::new(digest, decoded(value)?));
            }
            Part::Event(place) => {
                let _none = self.inbox.insert(place, decoded(value)?);
            }
            Part::Effect => {
                let (slot, record) = decoded(value)?;
                let _none = self.journal.insert(slot, record);
                let _new = self.passing.insert(key);
            }
        }
        Ok(())
    }
}

/// Sets `key` to `value` for good.
const fn put(key: Vec<u8>, value: Vec<u8>) -> Op {
    Op::Put {
        key,
        value,
        when: When::Always,
        lives: Lives::Ending(Ends::Never),
    }
}

fn encoded(value: &impl Serialize) -> Result<Vec<u8>, PlotError> {
    postcard::to_stdvec(value).map_err(|error| PlotError::Backend(error.to_string()))
}

pub(crate) fn decoded<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, PlotError> {
    postcard::from_bytes(bytes).map_err(|error| damaged(&error.to_string()))
}

/// The number that `digits` spell, as the Plot keeps those that a script adds to
/// or that others read.
///
/// # Errors
///
/// When they spell none.
pub(crate) fn number(digits: &[u8]) -> Result<u64, PlotError> {
    std::str::from_utf8(digits)
        .ok()
        .and_then(|digits| digits.parse().ok())
        .ok_or_else(|| damaged("a number that is none"))
}

fn damaged(what: &str) -> PlotError {
    PlotError::Backend(format!("the Plot cannot be read: {what}"))
}
