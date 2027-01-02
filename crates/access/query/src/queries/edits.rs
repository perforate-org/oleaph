//! Queries that change the graph.

use std::collections::BTreeMap;
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::{Either, join3, select};
use oleaph_client::Error::{self, Contended, Uncertain};
use oleaph_client::{Basis, Errand, Fate, Returned, Shards, Tries, Unmade};
use oleaph_gql::{
    Answer, Answered, Changes, Draft, Edit, Named, Refused, Staying, Unfit, Unplaced, Value,
    Writer, apart,
};
use oleaph_grants::Grants;
use oleaph_graph::GlobalVertexId;
use oleaph_meta::Assurance;
use oleaph_shard::SpaceId;
use oleaph_storage::Lifetime;
use oleaph_storage::group;

use super::access::{Access, Audience};
use super::hand::Hand;
use crate::asker::Asking;
use crate::numbers::Numbering;
use crate::queries::known::Counted;
use crate::sent::{Asked, Counting, Ran, Report, Task, Written};
use crate::stop::Stop;
use crate::unanswered::{Broken, Denial, Unanswered};

/// How long a node runs queries that were sent to it, before it changes
/// anything: the rest of what a client waits for an answer, three seconds,
/// is for that. Queries that take longer run where they were asked.
pub(super) const PATIENCE: Duration = Duration::from_secs(2);

/// Queries by the names that whoever asks them knows.
#[derive(Debug)]
pub(crate) struct Fitted {
    pub edits: Vec<Edit>,
    pub hand: Hand,
}

/// Queries with what they are by names.
type Fit<'a> = (&'a [Asked<'a>], &'a Fitted);

/// Runs edits, for whoever asks them.
pub(crate) struct Editor<'q, 'shards, S> {
    access: &'q Access<'shards, S>,
    /// How many vertices and edges each of the edits read that ran last.
    reads: Mutex<Vec<u64>>,
}

impl<'q, 'shards, S: Shards> Editor<'q, 'shards, S> {
    /// For whoever has `access` to the spaces.
    pub(crate) const fn new(access: &'q Access<'shards, S>) -> Self {
        Self {
            access,
            reads: Mutex::new(Vec::new()),
        }
    }

    /// Those that ran last read so much each.
    fn keep(&self, reads: Vec<u64>) {
        *self.reads.lock().unwrap_or_else(PoisonError::into_inner) = reads;
    }

    /// What was kept of that.
    fn take_reads(&self) -> Vec<u64> {
        std::mem::take(&mut *self.reads.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Adds what was kept of that to what is `counted` of each of `edits`.
    fn count(&self, counted: &[Counted], edits: &[Edit]) {
        let read = edits.iter().zip(self.take_reads());
        for (one, (edit, rows)) in counted.iter().zip(read) {
            one.read(rows, || edit.indexes());
        }
    }

    /// The answers of `space` to `asked`, which may change its graph,
    /// one after another, and which are `counted` each, unless `stop` has them stop
    /// before the changes are being made.
    pub(super) async fn edit(
        &self,
        space: SpaceId,
        asked: &[Asked<'_>],
        counted: &[Counted],
        stop: &Stop<'_>,
    ) -> Result<Vec<Answer>, Unanswered> {
        let mut fitted = stop
            .unless(apart(|| self.edits(space, asked)))
            .await
            .flatten()?;
        self.access.allow(&fitted.edits)?;
        // A committee's members take no node's word for what a query read.
        let mut is_sent = self.access.shards().assurance(space) == Some(Assurance::Cft);
        let mut tries = Tries::default();
        loop {
            // Whoever sets a sequence goes on from there with the next query.
            let sets = fitted.edits.iter().any(Edit::sets_numbers);
            let is_here = sets || self.access.is_apart(space);
            let elsewhere = if is_sent && !is_here {
                Box::pin(self.send(space, (asked, &fitted), &tries, stop)).await?
            } else {
                None
            };
            let done = if let Some(done) = elsewhere {
                done
            } else {
                is_sent = false;
                Box::pin(self.carry_out(space, (asked, &fitted), &tries, stop)).await?
            };
            let unmade = match done {
                Ok(answers) => {
                    self.count(counted, &fitted.edits);
                    return Ok(answers);
                }
                Err(unmade) => unmade,
            };
            if unmade == Unmade::Outdated {
                let _newer = self.access.catalog(space).await?;
                fitted = self.edits(space, asked).await?;
            }
            let again = stop
                .unless(apart(|| tries.again(self.access.shards(), unmade)))
                .await?;
            again.map_err(|why| fitted.hand.told(why))?;
            counted.iter().for_each(Counted::again);
        }
    }

    /// `asked` by the names of `space`. It learns those that they write.
    ///
    /// What it says of who may do what is as it was lately; why nothing comes of
    /// them, as it is now.
    async fn edits(&self, space: SpaceId, asked: &[Asked<'_>]) -> Result<Fitted, Unanswered> {
        let grants = self.access.last_granted(space);
        let fitted = self.fitted(space, asked, &grants).await;
        if fitted.is_ok() || self.access.is_trusted() {
            return fitted;
        }
        let newer = self.access.settled(space).await?;
        if newer == grants {
            fitted
        } else {
            self.fitted(space, asked, &newer).await
        }
    }

    /// The same where `grants` say who may do what.
    pub(crate) async fn fitted(
        &self,
        space: SpaceId,
        asked: &[Asked<'_>],
        grants: &Arc<Grants>,
    ) -> Result<Fitted, Unanswered> {
        let mut hand = self.access.hand(space, grants);
        if asked.iter().any(|(parsed, _)| parsed.is_edit()) {
            self.admit(space, &hand).await?;
        }
        let mut asks_beside = asked.iter().map(|(parsed, _)| parsed);
        let asks_beside = asks_beside.any(|parsed| parsed.asks_beside(hand.names()));
        // Whoever sees all is told of what is granted to others by the system alone.
        let told_of = if asks_beside && self.access.is_trusted() {
            self.access.granted_now(space).await?
        } else {
            Arc::clone(grants)
        };
        let edits_by = |by: &Hand| {
            let who = (self.access.asker(), &*told_of);
            Audience::new(by.names(), who).edits(asked)
        };
        let mut edits = edits_by(&hand);
        // One that is refused may be right by what was declared since, but for one
        // that asks the system. That is told what is declared now.
        let is_behind = edits.as_ref().map_or_else(
            |unfit| !matches!(unfit, Unfit::System(_)),
            |edits| asks_beside || has_unknown(edits) || !hand.is_known(),
        );
        // Names are learned only once the newest catalog lacks them: SQL
        // means a label that is there already, whatever its case.
        if is_behind {
            hand = hand.by(self.access.catalog(space).await?);
            edits = edits_by(&hand);
        }
        let names = edits.as_ref().err().and_then(unlearned);
        // They are told the same of a name that is hidden from them as of one
        // that nothing goes by.
        if let Some(names) = names {
            if hand.may_name(names) {
                let catalog = self.access.learn(space, names).await?;
                hand = hand.hearing(names, catalog);
                edits = edits_by(&hand);
            } else if let Some(fault) = hand.writer().and_then(Writer::unnamed) {
                return Err(Broken::Fault(fault).into());
            }
        }
        Ok(Fitted {
            edits: edits?,
            hand,
        })
    }

    /// Nothing, unless `space` is not for `hand` to change.
    async fn admit(&self, space: SpaceId, hand: &Hand) -> Result<(), Unanswered> {
        if hand.grants().is_none() {
            return Ok(());
        }
        if !hand.may_write() {
            return Err(Denial::Writing.into());
        }
        if self.access.shards().assurance(space).is_none() {
            // Nobody here had to know it yet.
            let _shards = self.access.shards().refresh().await;
        }
        // A committee cannot tell what a node let someone do from what it did
        // itself.
        if self.access.shards().assurance(space) == Some(Assurance::Cft) {
            Ok(())
        } else {
            Err(Denial::Unproved.into())
        }
    }

    /// Has a leader's node run `asked`, which are `edits`, and make their
    /// changes: their answers, or why the changes were not made. `None` when
    /// they are to run here instead, as nothing was changed or that is told
    /// here.
    async fn send(
        &self,
        space: SpaceId,
        (asked, Fitted { edits, .. }): Fit<'_>,
        tries: &Tries,
        stop: &Stop<'_>,
    ) -> Result<Option<Done>, Unanswered> {
        let home = edits.iter().find_map(Edit::heading);
        let once = self.access.delivery();
        let home = home.map(GlobalVertexId::vgp);
        let errand = Errand::new(self.access.shards(), space, home, tries);
        let Ok(encoded) = self.access.encode(&Task::Change(errand), asked) else {
            return Ok(None);
        };
        // One that is to stop is settled, and does not run here.
        let sent = stop
            .unless(apart(|| errand.send(self.access.shards(), encoded)))
            .await;
        let Ran { report, reads } = match sent.unwrap_or(Returned::Nothing) {
            // What does not decode may be of any run.
            Returned::Ran(ran) => Ran::decode(&ran).unwrap_or_else(|_| Report::Unknown.into()),
            Returned::Declined => Report::Declined.into(),
            Returned::Nothing => Report::Unknown.into(),
        };
        self.keep(reads);
        match report {
            Report::Done(answers) if answers.len() == edits.len() => Ok(Some(Ok(answers))),
            Report::Outrun => Ok(Some(Err(Unmade::Outrun(Contended)))),
            Report::Alike => Ok(Some(Err(Unmade::Alike))),
            Report::Declined => Ok(None),
            Report::Done(_) | Report::Unknown => match errand.settle(self.access.shards()).await {
                Some(Fate::Unmade) => Ok(None),
                // Their answers are kept.
                Some(Fate::Made) if once.is_some() => Ok(None),
                Some(Fate::Made) if edits.iter().any(Edit::tells) => Err(Unanswered::Unheard),
                Some(Fate::Made) => Ok(Some(Ok(vec![Answer::default(); edits.len()]))),
                None => Err(Broken::Unread(Uncertain).into()),
            },
        }
    }

    /// What becomes of `texts`, which came with `errand`; `None` when they
    /// cannot run here.
    pub(super) async fn report(
        &self,
        errand: &Errand,
        (asking, counting): (Asking, Counting),
        texts: &[Written],
    ) -> Option<Ran> {
        let counted = texts.iter().filter(|_| counting == Counting::Run);
        let counted = counted.map(|(text, given)| self.access.begin(errand.space(), (text, given)));
        let counted: Vec<_> = counted.collect();
        let ran = self.reported(errand, asking, texts).await;
        if let Some(Ran {
            report: Report::Done(answers),
            ..
        }) = &ran
        {
            for (one, answer) in counted.into_iter().zip(answers) {
                one.answered(answer);
            }
        } else {
            // Whoever sent them runs them, or sends them again.
            counted.into_iter().for_each(Counted::forget);
        }
        ran
    }

    async fn reported(&self, errand: &Errand, asking: Asking, texts: &[Written]) -> Option<Ran> {
        let access = self.access.of(asking);
        let theirs = Editor::new(&access);
        let report = self.reported_by(&theirs, errand, texts).await?;
        Some(Ran {
            report,
            reads: theirs.take_reads(),
        })
    }

    /// The same as `theirs` runs them, for whoever asks them.
    async fn reported_by(
        &self,
        theirs: &Editor<'_, 'shards, S>,
        errand: &Errand,
        texts: &[Written],
    ) -> Option<Report> {
        let asked = texts
            .iter()
            .map(|(text, parameters)| Ok((self.access.parsed(text)?, parameters)));
        let asked: Vec<_> = asked.collect::<Result<_, Unfit>>().ok()?;
        let space = errand.space();
        let basis = Basis::now(self.access.shards(), space);
        let found = async {
            if self.access.shards().assurance(space).is_none() {
                // Nobody here had to know it yet.
                let _shards = self.access.shards().refresh().await;
            }
            let fitted = theirs.edits(space, &asked).await?;
            theirs.found(&basis, (&asked, &fitted)).await
        };
        // Whoever sent them does not wait for longer.
        let late = self.access.shards().pause(PATIENCE);
        let Either::Left((found, _)) = select(pin!(found), pin!(late)).await else {
            return None;
        };
        let unmade = match found.ok()? {
            Ok(Found::Told(report)) => return Some(report),
            Ok(Found::New(answers, (changes, _staying))) => {
                let made = async {
                    let numbers = basis.number_as(&changes, errand).await?;
                    let answers = placed(answers, &numbers);
                    theirs.leave(&basis, &answers);
                    let _numbers = basis.commit_as(&changes, errand).await?;
                    Ok(Report::Done(answers))
                };
                match made.await {
                    Ok(report) => return Some(report),
                    Err(unmade) => unmade,
                }
            }
            Err(unmade) => unmade,
        };
        match unmade {
            Unmade::Outrun(error) => {
                if matches!(error, Error::Misrouted(_)) {
                    // Keys moved, as this node may be the last to hear.
                    let _shards = self.access.shards().refresh().await;
                }
                Some(Report::Outrun)
            }
            Unmade::Outdated => {
                let _newer = self.access.catalog(space).await.ok()?;
                Some(Report::Outrun)
            }
            Unmade::Failed(Uncertain) => Some(Report::Unknown),
            Unmade::Alike => Some(Report::Alike),
            // It is to come to the same where it was asked.
            Unmade::Taken(_) | Unmade::Failed(_) => None,
        }
    }

    /// Runs queries over `space` as it is now and makes their changes:
    /// their answers, or why the changes were not made.
    async fn carry_out(
        &self,
        space: SpaceId,
        fit: Fit<'_>,
        tries: &Tries,
        stop: &Stop<'_>,
    ) -> Result<Done, Unanswered> {
        let basis = Basis::now(self.access.shards(), space);
        let (answers, (changes, _staying)) = match stop
            .unless(apart(|| self.found(&basis, fit)))
            .await
            .flatten()?
        {
            Ok(Found::New(answers, made)) => (answers, made),
            Ok(Found::Told(Report::Done(answers))) => return Ok(Ok(answers)),
            Ok(Found::Told(_)) => return Err(Unanswered::Unheard),
            Err(unmade) => return Ok(Err(unmade)),
        };
        let made = async {
            let numbers = basis.number(&changes, tries).await?;
            let answers = placed(answers, &numbers);
            self.leave(&basis, &answers);
            let notices = answers.iter().flat_map(Answer::notices);
            self.access.have_told(&basis, notices.collect())?;
            let _numbers = basis.commit(&changes, tries).await?;
            Ok(answers)
        };
        Ok(made.await)
    }

    /// Has `answers` be kept once the changes of `basis` are made, if whoever
    /// asks may send the same again.
    fn leave(&self, basis: &Basis<'shards, S>, answers: &[Answer]) {
        let Some(delivery) = self.access.delivery() else {
            return;
        };
        let kept = Report::Done(answers.to_vec())
            .encode()
            .ok()
            .filter(|kept| kept.len() <= KEPT);
        let kept = kept.unwrap_or_else(|| Report::Unknown.encode().unwrap_or_default());
        let lifetime = Lifetime::Until(delivery.until().after(MARGIN));
        basis.leave(group::done(delivery.id().bytes()), kept, lifetime);
    }

    /// What whoever asks was told of the same before, if they were. Changes to
    /// `basis` are made only while they were not.
    async fn recalled(&self, basis: &Basis<'shards, S>) -> Result<Option<Report>, Unmade> {
        let Some(delivery) = self.access.delivery() else {
            return Ok(None);
        };
        let key = group::done(delivery.id().bytes());
        let Some(kept) = basis.value(&key).await? else {
            basis.rely(&key)?;
            return Ok(None);
        };
        Ok(Some(Report::decode(&kept).unwrap_or(Report::Unknown)))
    }

    /// Runs queries over `basis`: their answers, but for the ids of new
    /// vertices, and what they change, which is not changed yet.
    ///
    /// Nothing is told of them, not even why nothing comes of them, before it is
    /// sure who may do what. The changes are made only while that holds.
    async fn found(
        &self,
        basis: &Basis<'shards, S>,
        fit: Fit<'_>,
    ) -> Result<Result<Found, Unmade>, Unanswered> {
        let ran = Box::pin(self.ran(basis, fit));
        let Some(grants) = fit.1.hand.grants() else {
            return ran.await;
        };
        let (ran, granted, recalled) =
            join3(ran, self.access.granted_in(basis), self.recalled(basis)).await;
        match recalled {
            Ok(None) => {}
            Ok(Some(report)) => return Ok(Ok(Found::Told(report))),
            Err(unmade) => return Ok(Err(unmade)),
        }
        match granted? {
            Ok(granted) if granted == *grants => ran,
            Ok(_newer) => Ok(Err(Unmade::Outdated)),
            Err(unmade) => Ok(Err(unmade)),
        }
    }

    async fn ran(
        &self,
        basis: &Basis<'shards, S>,
        (asked, Fitted { edits, hand }): Fit<'_>,
    ) -> Result<Result<Found, Unmade>, Unanswered> {
        let mut hand = hand.clone();
        hand.rely(basis, edits);
        let graph = self.access.numbering(basis);
        let mut draft = hand.draft(&graph).in_room(&self.access.room());
        let mut answers = Vec::new();
        let mut reads = Vec::new();
        for (edit, (_, parameters)) in edits.iter().zip(asked) {
            let before = graph.rows();
            let step = self.step(basis.space(), ((edit, parameters), draft), &mut hand);
            let (answer, after) = match Box::pin(step).await? {
                Ok(done) => done,
                Err(unmade) => return Ok(Err(unmade)),
            };
            answers.push(hand.knowing(answer, graph.aftermath()));
            reads.push(graph.rows().saturating_sub(before));
            draft = after;
        }
        self.keep(reads);
        let staying = draft.staying();
        let concluded = self.conclude(basis.space(), draft, &hand).await?;
        Ok(concluded.map(|changes| Found::New(answers, (Box::new(changes), staying))))
    }

    /// Runs `edit` with its parameters on `draft`, of the graph of
    /// `space`, as `hand`, which goes by newer names in the end if there
    /// are: its answer, but for the ids of new vertices, and what the edits come
    /// to with it.
    pub(crate) async fn step<'run, 'basis>(
        &self,
        space: SpaceId,
        (edit, draft): (Given<'_>, Draft<'run, Numbering<'basis, 'shards, S>>),
        hand: &mut Hand,
    ) -> Result<Result<Stepped<'run, 'basis, 'shards, S>, Unmade>, Unanswered> {
        if let Some(writer) = hand.writer() {
            return self.step_as(space, (edit, draft), (hand, writer)).await;
        }
        let (edit, _) = edit;
        let mut edited = match Box::pin(draft.run(edit)).await {
            Ok(edited) => edited,
            Err(Broken::Unread(error)) => return Ok(Err(error.into())),
            Err(broken) => return self.breached(space, broken, hand).await,
        };
        // It is answered before anything changes, so that nothing can go
        // wrong with that any more once it has.
        self.access.heed(space, edited.mark(), hand.mark()).await;
        if !edit.holds_by(&self.access.latest(space)) {
            return Ok(Err(Unmade::Outdated));
        }
        let mut answered = edited.answer(hand.names()).await?;
        if matches!(answered, Answered::Numbered(_)) {
            *hand = hand.by(self.access.catalog(space).await?);
            answered = edited.answer(hand.names()).await?;
        }
        let (Answered::Named(answer) | Answered::Numbered(answer)) = answered;
        Ok(Ok((answer, edited.into_draft())))
    }

    /// The same as `writer`, who does no more than they were granted to.
    async fn step_as<'run, 'basis>(
        &self,
        space: SpaceId,
        (edit, draft): (Given<'_>, Draft<'run, Numbering<'basis, 'shards, S>>),
        (hand, writer): (&Hand, &Writer),
    ) -> Result<Result<Stepped<'run, 'basis, 'shards, S>, Unmade>, Unanswered> {
        let ran = match Box::pin(writer.run(edit, draft)).await {
            Ok(ran) => ran,
            Err(Broken::Unread(error)) => return Ok(Err(error.into())),
            // They may be granted something by a name that is new.
            Err(broken) => return self.breached(space, broken, hand).await,
        };
        if !edit.0.holds_by(&self.access.latest(space)) {
            return Ok(Err(Unmade::Outdated));
        }
        let (answered, after) = ran.into_parts();
        let answer = match answered {
            Answered::Named(answer) => answer,
            Answered::Numbered(answer) => {
                if !hand.goes_by(&*self.access.catalog(space).await?) {
                    return Ok(Err(Unmade::Outdated));
                }
                answer
            }
        };
        Ok(Ok((answer, after)))
    }

    /// What the edits of `draft`, which are over and were done by `hand`,
    /// change in the graph of `space`, or why they are to run again.
    pub(crate) async fn conclude(
        &self,
        space: SpaceId,
        draft: Draft<'_, Numbering<'_, 'shards, S>>,
        hand: &Hand,
    ) -> Result<Result<Changes, Unmade>, Unanswered> {
        match Box::pin(draft.conclude()).await {
            Ok(changes) => Ok(Ok(changes)),
            Err(Broken::Unread(error)) => Ok(Err(error.into())),
            Err(broken) => self.breached(space, hand.heard(broken), hand).await,
        }
    }

    /// What becomes of edits by `hand` that cannot be done, as `broken` says:
    /// they run again when what is declared by now may let them.
    async fn breached<T>(
        &self,
        space: SpaceId,
        broken: Broken,
        hand: &Hand,
    ) -> Result<Result<T, Unmade>, Unanswered> {
        if hand.goes_by(&*self.access.catalog(space).await?) {
            Err(hand.told(broken))
        } else {
            Ok(Err(Unmade::Outdated))
        }
    }
}

/// An edit and its parameters.
type Given<'e> = (&'e Edit, &'e BTreeMap<String, Value>);

/// What an edit answers, and the graph as it leaves it.
type Stepped<'run, 'basis, 'shards, S> = (Unplaced, Draft<'run, Numbering<'basis, 'shards, S>>);

/// What edits come to.
enum Found {
    /// These answers and changes, which are to be made, and the memory of the changes.
    New(Vec<Unplaced>, (Box<Changes>, Staying)),
    /// What was told of them before, when they were done.
    Told(Report),
}

/// The most that is kept of what somebody was told, in bytes. Whoever was told
/// more hears only that it is done if they ask again.
const KEPT: usize = 64 << 10;

/// How long it is kept once the request that asked is not taken any more, for
/// clocks that are behind.
const MARGIN: Duration = Duration::from_secs(60);

/// What edits that ran once came to: their answers, or why nothing is
/// changed.
type Done = Result<Vec<Answer>, Unmade>;

/// `answers` with the new vertices where they are `placed`.
fn placed(
    answers: Vec<Unplaced>,
    placed: &BTreeMap<GlobalVertexId, GlobalVertexId>,
) -> Vec<Answer> {
    let answers = answers.into_iter();
    answers.map(|answer| answer.placed(placed)).collect()
}

/// The names that `unfit` says are to be learned.
pub(crate) const fn unlearned(unfit: &Unfit) -> Option<&Vec<Named>> {
    if let Unfit::Refused(Refused::Unlearned(names)) = unfit {
        Some(names)
    } else {
        None
    }
}

/// Whether one of `edits` looks for a name that its catalog lacks.
fn has_unknown(edits: &[Edit]) -> bool {
    edits.iter().any(|edit| !edit.unknown().is_empty())
}
