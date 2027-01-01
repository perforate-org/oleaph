//! What the apps of a space ask of a daemon, and what came of it.

use std::collections::BTreeMap;
use std::sync::Arc;

use lenticel_core::{Job, JobEnd, JobId, JobState};
use lenticel_http::{JobReply, JobRequest};
use oleaph_client::{Direct, Error, Shards};
use oleaph_shard::SpaceId;
use oleaph_storage::{
    Answer, DaemonName, Deadline, KeyValue, Line, MailId, Mailed, Op, Request, Response, Script,
    Unanswered,
};
use serde::{Deserialize, Serialize};

use super::arrived::Arrived;
use super::home::{Address, Home};
use crate::names::{Names, Slip};
use crate::value::{Damaged, decoded, encoded, put};

/// How often a change of the mailbox starts over because another came first.
const TRIES: usize = 10;

/// The mailbox of a daemon in a space (`specs/mailbox`).
///
/// The leader of each shard whose apps ask something of the daemon
/// [brings](Self::bring) it here, whether or not the daemon runs. A mail
/// waits as a job of the daemon's runner, which
/// [`PlotStore::next_job`](lenticel_core::PlotStore::next_job) hands out,
/// oldest first. The write that ends the job's turn keeps how it ended until
/// the leader [forgets](Self::forget) it, which it does once the app was
/// told.
///
/// Nothing here is fenced: any two may do the same at the same time.
///
/// The shards of the apps go by what it says: that a mail is here, and how it
/// ended. So it says either only once no power loss takes it back, however
/// often the disks of its space are synced.
#[derive(Debug)]
pub struct OleaphMailbox<S> {
    shards: Arc<S>,
    space: SpaceId,
    names: Names,
}

/// A mail as it is brought: a request, and where the answer goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Letter {
    id: MailId,
    home: Home,
    payload: Vec<u8>,
}

impl Letter {
    /// The mail `id`, which asks `request`, and whose answer goes to the
    /// shard that holds `home`.
    #[must_use]
    pub fn new(id: MailId, home: Vec<u8>, request: &Request) -> Self {
        Self::to(id, Home::Here(home), request)
    }

    /// The mail of an app of another space, which asks `request`, and whose
    /// answer goes to `address`.
    pub(super) fn abroad(address: Address, request: &Request) -> Self {
        Self::to(address.number(), Home::Abroad(address), request)
    }

    fn to(id: MailId, home: Home, request: &Request) -> Self {
        // The runner answers one with no payload that it cannot be read.
        let payload = asked(request).unwrap_or_default();
        Self { id, home, payload }
    }

    /// Which mail it is.
    #[must_use]
    pub const fn id(&self) -> MailId {
        self.id
    }

    /// How many bytes its request takes.
    #[must_use]
    pub const fn size(&self) -> usize {
        self.payload.len()
    }
}

/// `request` as a runner takes it, if it can be one.
fn asked(request: &Request) -> Option<Vec<u8>> {
    let method = request.method().to_string();
    let asked = JobRequest::new(&method, request.url(), request.body().to_vec()).ok()?;
    let mut headers = request.headers().iter();
    let asked = headers.try_fold(asked, |asked, (name, value)| asked.with_header(name, value));
    Some(asked.ok()?.encode())
}

/// A job as it waits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Waiting {
    job: Job,
    /// Where it is told how it ended.
    home: Home,
}

impl Waiting {
    /// The job, and where it is told how it ended.
    pub(crate) fn into_parts(self) -> (Job, Home) {
        (self.job, self.home)
    }
}

/// How a job ended, and where that is told.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Ended {
    end: End,
    home: Home,
}

/// How a job ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum End {
    /// As its turn did.
    Done(JobEnd),
    /// Nobody took it on in time.
    Expired,
}

impl End {
    /// What the app is told.
    fn told(self) -> Result<Response, Unanswered> {
        let reply = match self {
            Self::Done(JobEnd::Reply(reply)) => reply,
            Self::Expired => return Err(Unanswered::Expired),
            Self::Done(JobEnd::GivenUp | _) => return Err(Unanswered::GivenUp),
        };
        let reply = JobReply::decode(&reply).map_err(|_| Unanswered::Failed)?;
        let response = reply.response();
        let headers = response.headers().iter();
        let headers = headers.map(|(name, value)| (name.as_str().into(), value.clone()));
        let body = response.body().to_vec();
        Ok(Response::new(response.status(), headers.collect(), body))
    }
}

/// Ends the job `id` that waits at `place` as `end` says, for `home` to be
/// told.
pub(crate) fn ended(
    names: &Names,
    (id, place): (&JobId, u64),
    end: &JobEnd,
    home: Home,
) -> Result<Vec<Op>, Damaged> {
    let end = End::Done(end.clone());
    ends(names, (id.as_bytes(), place), &Ended { end, home })
}

fn ends(names: &Names, (id, place): (&[u8], u64), ended: &Ended) -> Result<Vec<Op>, Damaged> {
    let mut ops = gone(names, (id, place));
    ops.push(put(names.mailbox(Slip::Ended(id)), encoded(ended)?));
    Ok(ops)
}

/// Takes the job `id` away that waits at `place`.
fn gone(names: &Names, (id, place): (&[u8], u64)) -> Vec<Op> {
    let slips = [Slip::Waiting(place), Slip::Place(id)];
    let keys = slips.map(|slip| names.mailbox(slip));
    keys.map(|key| Op::Take { key }).into()
}

/// The bytes that name `id` as a job.
fn named(id: MailId) -> Vec<u8> {
    <[u8; MailId::LEN]>::from(id).into()
}

/// The mail that `bytes` name as a job.
fn mail(bytes: &[u8]) -> Option<MailId> {
    <[u8; MailId::LEN]>::try_from(bytes).ok().map(MailId::from)
}

impl<S: Shards + Send + Sync> OleaphMailbox<S> {
    /// The mailbox of `daemon` in `space`, which `shards` reach.
    #[must_use]
    pub fn new(shards: Arc<S>, space: SpaceId, daemon: &DaemonName) -> Self {
        Self::of(shards, space, Names::of(daemon))
    }

    pub(crate) const fn of(shards: Arc<S>, space: SpaceId, names: Names) -> Self {
        Self {
            shards,
            space,
            names,
        }
    }

    /// Now, on the clock that says whether a mail waited too long.
    pub(super) fn now(&self) -> Deadline {
        S::now(&self.shards)
    }

    /// Which of `mails` are not here and never were.
    ///
    /// # Errors
    ///
    /// Without an answer from the shard of the mailbox.
    pub async fn missing(&self, mails: &[MailId]) -> Result<Vec<MailId>, Error> {
        let lines = mails.iter().map(|id| (id.line(), Arrived::default()));
        let mut lines: BTreeMap<_, _> = lines.collect();
        let keys = lines.keys().map(|line| self.line(*line)).collect();
        for (arrived, held) in lines.values_mut().zip(self.read(keys).await?) {
            *arrived = numbers(held.as_deref())?;
        }
        let has = |id: &MailId| {
            let line = lines.get(&id.line());
            line.is_some_and(|line| line.has(id.number()))
        };
        let missing: Vec<_> = mails.iter().filter(|id| !has(id)).copied().collect();
        if missing.len() < mails.len() {
            self.firm().await?;
        }
        Ok(missing)
    }

    /// Puts `letters` behind those that wait, in one write and in their
    /// order, but for those that were brought before.
    ///
    /// # Errors
    ///
    /// Without an answer from the shard of the mailbox: they may be there or
    /// not.
    pub async fn bring(&self, letters: &[Letter]) -> Result<(), Error> {
        let mut lines: Vec<_> = letters.iter().map(|letter| letter.id.line()).collect();
        lines.sort_unstable();
        lines.dedup();
        let keys = lines.iter().map(|line| self.line(*line));
        let keys = std::iter::once(self.names.mailbox(Slip::Last)).chain(keys);
        self.change(keys.collect(), |held| {
            let (last, held) = held
                .split_first()
                .ok_or_else(|| Damaged::new("no answer"))?;
            let arrived = held.iter().map(|held| numbers(held.as_deref()));
            let arrived = arrived.collect::<Result<Vec<_>, _>>()?;
            let arrived = lines.iter().copied().zip(arrived).collect();
            Ok((
                (),
                self.brought(number(last.as_deref())?, arrived, letters)?,
            ))
        })
        .await?;
        self.firm().await
    }

    /// Waits until no power loss takes back what the mailbox holds.
    async fn firm(&self) -> Result<(), Error> {
        let key = self.names.mailbox(Slip::Last);
        Direct::new(&*self.shards).firm(self.space, &key).await
    }

    /// Puts those of `letters` behind the `last` place that are not among
    /// `arrived`.
    fn brought(
        &self,
        mut last: u64,
        mut arrived: BTreeMap<Line, Arrived>,
        letters: &[Letter],
    ) -> Result<Vec<Op>, Error> {
        let mut ops = Vec::new();
        for letter in letters {
            let line = arrived.entry(letter.id.line()).or_default();
            if line.add(letter.id.number()) {
                let job = Job::new(JobId::new(named(letter.id)), letter.payload.clone());
                let home = letter.home.clone();
                last = self.waits(&mut ops, last, &Waiting { job, home })?;
            }
        }
        if ops.is_empty() {
            return Ok(ops);
        }
        ops.push(self.last(last));
        for (line, numbers) in &arrived {
            ops.push(put(self.line(*line), encoded(numbers)?));
        }
        Ok(ops)
    }

    /// Puts `waiting` at the place after `place`, which it returns.
    fn waits(&self, ops: &mut Vec<Op>, place: u64, waiting: &Waiting) -> Result<u64, Error> {
        // From 1, as a key that holds no place reads as 0.
        let place = place.checked_add(1).ok_or_else(|| Damaged::new("full"))?;
        let id = waiting.job.id().as_bytes();
        let slips = [
            (Slip::Place(id), place.to_string().into_bytes()),
            (Slip::Waiting(place), encoded(waiting)?),
        ];
        ops.extend(slips.map(|(slip, value)| put(self.names.mailbox(slip), value)));
        Ok(place)
    }

    /// Notes that `place` was the last one given.
    fn last(&self, place: u64) -> Op {
        put(
            self.names.mailbox(Slip::Last),
            place.to_string().into_bytes(),
        )
    }

    /// What came of each of `mails`, or `None` while it waits, or if it was
    /// forgotten.
    ///
    /// # Errors
    ///
    /// Without an answer from the shard of the mailbox.
    pub async fn came_of(
        &self,
        mails: &[MailId],
    ) -> Result<Vec<Option<Result<Response, Unanswered>>>, Error> {
        let keys = mails.iter().map(|id| self.ended(&named(*id)));
        let held = self.read(keys.collect()).await?;
        if held.iter().any(Option::is_some) {
            self.firm().await?;
        }
        held.into_iter()
            .map(|held| {
                let ended = held.map(|held| decoded::<Ended>(&held)).transpose()?;
                Ok(ended.map(|ended| ended.end.told()))
            })
            .collect()
    }

    /// Gives up the mail `id`, whose answer goes to the shard of `home`, if
    /// it still waits: a turn that is at it cannot end any more.
    ///
    /// # Errors
    ///
    /// Without an answer from the shard of the mailbox: it may be given up or
    /// not.
    pub async fn expire(&self, id: MailId, home: &[u8]) -> Result<(), Error> {
        self.give_up(id, &Home::Here(home.to_vec())).await
    }

    /// As [`Self::expire`], for `home` to be told.
    pub(super) async fn give_up(&self, id: MailId, home: &Home) -> Result<(), Error> {
        let id = named(id);
        let keys = vec![self.names.mailbox(Slip::Place(&id))];
        self.change(keys, |held| {
            let place = number(held.first().and_then(Option::as_deref))?;
            if place == 0 {
                return Ok(((), Vec::new()));
            }
            let ended = Ended {
                end: End::Expired,
                home: home.clone(),
            };
            let ops = ends(&self.names, (&id, place), &ended);
            Ok(((), ops?))
        })
        .await
    }

    /// Forgets what came of `mails`: their apps were told, and await them no
    /// more.
    ///
    /// # Errors
    ///
    /// Without an answer from the shard of the mailbox: they may be forgotten
    /// or not.
    pub async fn forget(&self, mails: &[MailId]) -> Result<(), Error> {
        let keys = mails.iter().map(|id| self.ended(&named(*id)));
        let script = keys.fold(Script::new(), Script::take);
        let ran = Direct::new(&*self.shards).run(self.space, script).await;
        ran.map(drop)
    }

    /// Every mail of the space's own apps that ended and was not forgotten,
    /// with the key whose shard is to be told.
    ///
    /// # Errors
    ///
    /// Without an answer from the shard of the mailbox.
    pub async fn untold(&self) -> Result<Vec<(MailId, Vec<u8>)>, Error> {
        let ended = self.all_ended().await?.into_iter();
        let here = ended.filter_map(|(id, ended)| match ended.home {
            Home::Here(home) => Some((id, home)),
            Home::Abroad(_) => None,
        });
        Ok(here.collect())
    }

    /// Every mail of the apps of `space` that ended and was not forgotten,
    /// with what its shard is to be told.
    pub(super) async fn untold_to(&self, space: &str) -> Result<Vec<(MailId, Mailed)>, Error> {
        let ended = self.all_ended().await?.into_iter();
        let there = ended.filter_map(|(id, ended)| match ended.home {
            Home::Here(_) => None,
            Home::Abroad(address) => Some((id, address.tells(space, ended.end.told())?)),
        });
        let there: Vec<_> = there.collect();
        if !there.is_empty() {
            self.firm().await?;
        }
        Ok(there)
    }

    /// Every mail that ended and was not forgotten.
    async fn all_ended(&self) -> Result<Vec<(MailId, Ended)>, Error> {
        let span = self.names.ended().ok_or_else(|| Damaged::new("no span"))?;
        let entries = Direct::new(&*self.shards).range(self.space, &span).await?;
        let mails = entries.iter().map(|entry| self.ended_mail(entry));
        let mails = mails.collect::<Result<Vec<_>, _>>()?;
        Ok(mails.into_iter().flatten().collect())
    }

    /// The mail that `entry` tells the end of: none if it is of another job.
    fn ended_mail(&self, (key, value): &KeyValue) -> Result<Option<(MailId, Ended)>, Error> {
        let Some(id) = self.names.ended_job(key).and_then(mail) else {
            return Ok(None);
        };
        Ok(Some((id, decoded(value)?)))
    }

    /// Leaves `job` behind those that wait, unless it is here.
    pub(crate) async fn leave(&self, job: &Job) -> Result<JobState, Error> {
        let id = job.id().as_bytes();
        let slips = [Slip::Last, Slip::Place(id), Slip::Ended(id)];
        let keys = slips.map(|slip| self.names.mailbox(slip));
        self.change(keys.into(), |held| {
            let [last, place, ended] = held else {
                return Err(Damaged::new("no answer").into());
            };
            if let Some(state) = state(place.as_deref(), ended.as_deref())? {
                return Ok((state, Vec::new()));
            }
            let mut ops = Vec::new();
            let waiting = Waiting {
                job: job.clone(),
                home: Home::Here(Vec::new()),
            };
            let given = self.waits(&mut ops, number(last.as_deref())?, &waiting)?;
            ops.push(self.last(given));
            Ok((JobState::Waiting, ops))
        })
        .await
    }

    /// Where the job `id` is, if it is here.
    pub(crate) async fn find(&self, id: &JobId) -> Result<Option<JobState>, Error> {
        let held = self.read(self.job(id)).await?;
        let [place, ended] = held.as_slice() else {
            return Err(Damaged::new("no answer").into());
        };
        Ok(state(place.as_deref(), ended.as_deref())?)
    }

    /// Removes the job `id`, and shows where it was.
    pub(crate) async fn remove(&self, id: &JobId) -> Result<Option<JobState>, Error> {
        self.change(self.job(id), |held| {
            let [place, ended] = held else {
                return Err(Damaged::new("no answer").into());
            };
            let state = state(place.as_deref(), ended.as_deref())?;
            let mut ops = Vec::new();
            if state.is_some() {
                ops = gone(&self.names, (id.as_bytes(), number(place.as_deref())?));
                ops.push(Op::Take {
                    key: self.ended(id.as_bytes()),
                });
            }
            Ok((state, ops))
        })
        .await
    }

    /// The keys that tell where the job `id` is.
    fn job(&self, id: &JobId) -> Vec<Vec<u8>> {
        let id = id.as_bytes();
        vec![self.names.mailbox(Slip::Place(id)), self.ended(id)]
    }

    fn ended(&self, id: &[u8]) -> Vec<u8> {
        self.names.mailbox(Slip::Ended(id))
    }

    fn line(&self, line: Line) -> Vec<u8> {
        self.names.mailbox(Slip::Line(line.bytes()))
    }

    /// What `keys` hold, as of one moment.
    async fn read(&self, keys: Vec<Vec<u8>>) -> Result<Vec<Option<Vec<u8>>>, Error> {
        let script = keys.into_iter().fold(Script::new(), Script::get);
        let answers = Direct::new(&*self.shards).run(self.space, script).await?;
        let held = answers.into_iter().map(|answer| {
            let Answer::Value(value) = answer else {
                return Err(Damaged::new("no value").into());
            };
            Ok(value)
        });
        held.collect()
    }

    /// Changes the mailbox as `decide` says of what `keys` hold, if they
    /// still do: `decide` may run several times.
    async fn change<T>(
        &self,
        keys: Vec<Vec<u8>>,
        decide: impl Fn(&[Option<Vec<u8>>]) -> Result<(T, Vec<Op>), Error> + Send + Sync,
    ) -> Result<T, Error> {
        let direct = Direct::new(&*self.shards);
        for _ in 0..TRIES {
            let watched = direct.watch(self.space, &keys).await?;
            let (answer, ops) = decide(&self.read(keys.clone()).await?)?;
            if ops.is_empty() {
                return Ok(answer);
            }
            let script = ops.into_iter().fold(Script::new(), Script::then);
            match direct.run_watching(self.space, script, watched).await {
                Ok(_) => return Ok(answer),
                Err(error) if error.is_outdated() => {}
                Err(error) => return Err(error),
            }
        }
        Err(Error::Contended)
    }
}

/// Where a job is whose place and end these are.
fn state(place: Option<&[u8]>, ended: Option<&[u8]>) -> Result<Option<JobState>, Damaged> {
    if place.is_some() {
        return Ok(Some(JobState::Waiting));
    }
    let ended = ended.map(decoded::<Ended>).transpose()?;
    Ok(ended.map(|ended| {
        JobState::Ended(match ended.end {
            End::Done(end) => end,
            End::Expired => JobEnd::GivenUp,
        })
    }))
}

/// The number that a key holds in decimal, none being 0.
fn number(held: Option<&[u8]>) -> Result<u64, Damaged> {
    Ok(held
        .map(crate::value::number)
        .transpose()?
        .unwrap_or_default())
}

/// The numbers of a line that a key says arrived.
fn numbers(held: Option<&[u8]>) -> Result<Arrived, Damaged> {
    Ok(held.map(decoded).transpose()?.unwrap_or_default())
}
