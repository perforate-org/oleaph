//! What a connection asks as one.
//!
//! A statement by itself is a transaction of its own, which the shards
//! carry out in as few round trips as there can be. Between `BEGIN` and
//! `COMMIT`, and where a client sends several statements without waiting
//! for the first, they are one transaction together.

mod aside;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::future::pending;
use std::time::Duration;

use futures_util::future::BoxFuture;
use leaph_sql::{Access, Lock, LockAct, Next, Recall, Session, Term, Turn, Verb};
use oleaph_client::Shards;
use oleaph_gql::{Answer, Asks, Explained, Memory, Sequence, Whose, apart};
use oleaph_query::{
    Denial, Notice, Path, Queries, Room, Saved, Text, Timing, Transaction, Unanswered, Value, Voice,
};
use oleaph_shard::SpaceId;
use oleaph_storage::Deadline;

use self::aside::Aside;
use super::listen::{Listens, Word, told};
use super::locks::{self, Locks, Taking, Wish};
use super::prepared::{Data, Over, Prepared, Tables};
use super::settings::{Presence, Settings, Span};
use super::temporary::{Side, Temporary};
use crate::cancel::Entry;
use crate::guests::Rights;
use crate::refusal::{Refusal, State};
use crate::reply::Standing;

/// How long a connection waits at most, once a committee told what it said, to
/// hear of that itself.
const ECHO: Duration = Duration::from_secs(1);

/// Whether a statement comes by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Company {
    /// It does.
    Alone,
    /// Others come with it, which are to be done with it or not at all.
    Others,
}

/// What names of a sequence stand for.
#[derive(Debug, Clone, Copy)]
enum Found {
    Named(Sequence, Whose),
    /// A column that nothing numbers.
    Unnumbered,
}

impl Found {
    /// The number that it gave last as far as `memory` knows, NULL where it gives none.
    fn last(self, memory: &Memory) -> Option<Value> {
        match self {
            Self::Named(sequence, whose) => memory.current(&sequence, whose).map(Value::Int64),
            Self::Unnumbered => Some(Value::Null),
        }
    }
}

/// The transaction that a connection is in, if any.
#[derive(Debug)]
pub(super) struct Block<'a, S> {
    shards: &'a S,
    /// Asked by the client: as one who is trusted, or by what they were
    /// granted.
    queries: Queries<'a, S>,
    rights: Rights,
    space: SpaceId,
    /// What statements are told that ask about the connection.
    session: Presence,
    open: Option<Open<'a, S>>,
    locks: Locks<'a, S>,
    listens: Listens,
    temporary: Temporary,
    /// The numbers that sequences gave it.
    memory: Memory,
}

/// A transaction that is not over.
#[derive(Debug)]
struct Open<'a, S> {
    begun: Begun,
    since: Duration,
    /// How long it may take, and since when, as it was asked last.
    limit: Option<(Option<Duration>, Duration)>,
    work: Work<'a, S>,
    /// Where it can go back to, by name, the newest last, each with how many
    /// words there were.
    saves: Vec<(String, (Saved, usize))>,
    /// What it has done about channels once it is.
    words: Vec<Word>,
    /// The locks that were held as it began to change something, and are.
    relies: Vec<Wish>,
}

/// How a transaction began, and so how it ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Begun {
    /// By `BEGIN`: it goes on until the client says.
    Said,
    /// The same, and a statement of it failed: it only goes back.
    Failed,
    /// By several statements at once. It is over when they are.
    Unsaid,
}

/// What a transaction did so far.
#[derive(Debug)]
enum Work<'a, S> {
    /// Nothing, and this is what it may do.
    Nothing(Access),
    /// It reads, all of it as of one moment, and changes nothing: this is why.
    Reads(Deadline, State),
    /// It reads, and it may change what it reads.
    Changes(Box<Transaction<'a, S>>),
}

impl<S> Work<'_, S> {
    /// What it may do, as far as someone said.
    const fn access(&self) -> Access {
        match self {
            Self::Nothing(access) => *access,
            Self::Reads(_, State::ReadOnly) => Access::ReadOnly,
            Self::Reads(..) => Access::Unsaid,
            Self::Changes(_) => Access::ReadWrite,
        }
    }

    /// Why `verb` is not done where it only reads.
    fn may_not(&self, verb: Verb) -> Refusal {
        if matches!(self, Self::Reads(_, State::Forbidden)) {
            return Unanswered::from(Denial::Writing).into();
        }
        let said = format!("cannot execute {verb} in a read-only transaction");
        Refusal::new(State::ReadOnly, said)
    }
}

impl<'a, S: Shards> Block<'a, S> {
    /// None yet, of a connection to `space` on `shards`, which asks those
    /// of `queries` that it has `rights` to. What is asked about the
    /// connection, `session` says, and it hears what it `listens` on.
    pub(super) fn new(
        (shards, space): (&'a S, SpaceId),
        (queries, rights): (Queries<'a, S>, Rights),
        session: Presence,
        listens: Listens,
    ) -> Self {
        Self {
            shards,
            queries: match rights {
                Rights::Whole => queries,
                Rights::Granted(who) => queries.by(who),
            },
            rights,
            space,
            session,
            open: None,
            locks: Locks::new(shards, space),
            listens,
            temporary: Temporary::default(),
            memory: Memory::default(),
        }
    }

    /// The memory for one thing more that the connection does.
    pub(super) fn room(&self) -> Room {
        self.temporary.room()
    }

    /// The same, whose queries take their memory of what `room` does, and so do its
    /// temporary tables.
    pub(super) fn in_room(self, room: &Room) -> Self {
        Self {
            queries: self.queries.in_room(room.clone()),
            temporary: Temporary::in_room(room.clone()),
            ..self
        }
    }

    /// Whether the client is who is called `name`.
    pub(super) fn is_of(&self, name: &str) -> bool {
        self.session.is_of(name)
    }

    /// The one statement in `text`, whose names are looked for in `path`, as
    /// [`Prepared::of`].
    ///
    /// # Errors
    ///
    /// When there are more, or it means nothing.
    pub(super) async fn prepare(
        &self,
        (text, path): (&str, Path),
        told: &[u32],
    ) -> Result<Prepared, Refusal> {
        Prepared::of(self.tables(path), text, told).await
    }

    /// The tables that there are, where one is looked for in `path` that does not say its
    /// schema.
    fn tables(&self, path: Path) -> Tables<'_, 'a, S> {
        let over = match self.open.as_ref().map(|open| &open.work) {
            Some(Work::Changes(transaction)) => Over::Within(transaction),
            None | Some(Work::Nothing(_) | Work::Reads(..)) => Over::Of(&self.queries, self.space),
        };
        Tables::new((over, &self.temporary), path)
    }

    /// How it is, as the client is told.
    pub(super) fn standing(&self) -> Standing {
        match self.open.as_ref().map(|open| open.begun) {
            None | Some(Begun::Unsaid) => Standing::Idle,
            Some(Begun::Said) => Standing::Within,
            Some(Begun::Failed) => Standing::Failed,
        }
    }

    /// Whether there is nothing that it can take back: all that it did is done.
    pub(super) const fn is_settled(&self) -> bool {
        self.open.is_none()
    }

    /// How many savepoints there are that it can go back to.
    pub(super) fn saves(&self) -> usize {
        self.open.as_ref().map_or(0, |open| open.saves.len())
    }

    /// Something failed: nothing of the transaction is to be done.
    pub(super) fn fail(&mut self) {
        if let Some(open) = &mut self.open {
            if open.begun == Begun::Unsaid {
                self.open = None;
                self.temporary.back(0);
            } else {
                open.begun = Begun::Failed;
            }
        }
    }

    /// `parameters`, and what there is to know of the connection, which has these
    /// `settings`, for the statement `text` that `asks` that.
    fn told<'p>(
        &self,
        (text, asks): (&Text, Asks),
        parameters: &'p BTreeMap<String, Value>,
        settings: &Settings,
    ) -> Cow<'p, BTreeMap<String, Value>> {
        if asks == Asks::Nothing {
            return Cow::Borrowed(parameters);
        }
        let mut told = parameters.clone();
        let now = self.now();
        let begun = self.open.as_ref().map_or(now, |open| open.since);
        told.extend(self.session.during(settings, text.as_str(), (now, begun)));
        Cow::Owned(told)
    }

    /// Nothing, unless the statement `text` that is to do `verb` to the data is refused
    /// whatever else it says.
    ///
    /// # Errors
    ///
    /// Why it is.
    pub(super) async fn may(&self, verb: Verb, text: Option<&Text>) -> Result<(), Refusal> {
        self.check()?;
        self.locks.check()?;
        let looked = match text {
            Some(text) => self.temporary.look(text)?,
            None => None,
        };
        if looked.is_some_and(|looked| looked.side() == Side::Own) {
            return self.may_aside(verb);
        }
        match self.open.as_ref().map(|open| &open.work) {
            Some(Work::Changes(_)) => Ok(()),
            Some(work @ (Work::Reads(..) | Work::Nothing(Access::ReadOnly))) => {
                Err(work.may_not(verb))
            }
            Some(Work::Nothing(_)) | None => {
                if self.queries.may_write(self.space).await? {
                    Ok(())
                } else {
                    Err(Unanswered::from(Denial::Writing).into())
                }
            }
        }
    }

    /// Nothing, unless what is to do `verb` to temporary tables is refused: whoever only
    /// reads changes the rows of those, which nobody else sees, and not what tables there
    /// are.
    fn may_aside(&self, verb: Verb) -> Result<(), Refusal> {
        let is_of_rows = matches!(
            verb,
            Verb::Select | Verb::Insert | Verb::Update | Verb::Delete | Verb::Merge
        );
        match self.open.as_ref().map(|open| &open.work) {
            Some(work) if !is_of_rows && work.access() == Access::ReadOnly => {
                Err(work.may_not(verb))
            }
            _ => Ok(()),
        }
    }

    /// The answer to `text`, which is to do `verb` and `asks` that, over a
    /// connection with these `settings`.
    ///
    /// # Errors
    ///
    /// Why there is none. The transaction is then to [fail](Self::fail).
    pub(super) async fn ask(
        &mut self,
        (verb, text, asks): (Verb, &Text, Asks),
        parameters: &BTreeMap<String, Value>,
        (company, entry): (Company, &Entry),
        settings: &Settings,
    ) -> Result<Answer, Refusal> {
        self.check()?;
        self.locks.check()?;
        let Some(looked) = self.temporary.look(text)? else {
            let statement = (verb, text, asks);
            return apart(|| self.asked(statement, parameters, (company, entry), settings)).await;
        };
        let mut aside = Aside::new(self, (company, entry), settings);
        apart(|| aside.ask((verb, text, asks), &looked, parameters)).await
    }

    /// The same, of a statement that has nothing to do with temporary tables.
    async fn asked(
        &mut self,
        (verb, text, asks): (Verb, &Text, Asks),
        parameters: &BTreeMap<String, Value>,
        (company, entry): (Company, &Entry),
        settings: &Settings,
    ) -> Result<Answer, Refusal> {
        let parameters = &*settings.placed(self.told((text, asks), parameters, settings));
        let queries = &self.queries;
        if self.open.is_none() && company == Company::Alone {
            let text = text.clone();
            let asked = |stop| -> BoxFuture<'_, _> {
                apart(|| queries.ask_until(self.space, text, parameters, stop))
            };
            let answer = entry.until_stopped(asked).await?;
            self.memory.keep(answer.recalled(), Whose::Shared);
            self.say(answer.notices().collect()).await?;
            return Ok(answer);
        }
        let now = self.now();
        let open = self
            .open
            .get_or_insert_with(|| Open::new((Begun::Unsaid, now), Access::Unsaid));
        open.start((queries, self.space), (self.shards, &self.locks))
            .await?;
        match &mut open.work {
            Work::Changes(transaction) => {
                let asked = apart(|| transaction.ask(text.clone(), parameters));
                let answer = entry.unless_stopped(asked).await?;
                // Whoever said `BEGIN` may go back to a savepoint and on from there,
                // and so may `DO`.
                if open.begun != Begun::Unsaid || !open.saves.is_empty() {
                    entry.unless_stopped(transaction.claim()).await?;
                }
                open.words.extend(answer.notices().map(Word::Tell));
                self.memory.keep(answer.recalled(), Whose::Shared);
                Ok(answer)
            }
            Work::Reads(moment, _) if verb == Verb::Select => {
                let at = (self.space, *moment);
                let asked = apart(|| queries.read_at(at, text.clone(), parameters));
                entry.unless_stopped(asked).await
            }
            work @ (Work::Reads(..) | Work::Nothing(_)) => Err(work.may_not(verb)),
        }
    }

    /// Has the constraints that may wait be checked as `timing` says for the rest
    /// of the transaction, which came in `company`: what else there is to say.
    ///
    /// # Errors
    ///
    /// When there is none of those that it names, or one is to be checked now that
    /// does not hold. The transaction is then to [fail](Self::fail).
    pub(super) async fn time(
        &mut self,
        timing: &Timing,
        company: Company,
        entry: &Entry,
    ) -> Result<Option<Refusal>, Refusal> {
        self.check()?;
        self.locks.check()?;
        let queries = &self.queries;
        // Where nothing changes, there is nothing but the names to look at.
        let mut aside = queries.begin(self.space);
        if self.open.is_none() && company == Company::Alone {
            entry.unless_stopped(aside.heed(timing)).await?;
            let said = "SET CONSTRAINTS can only be used in transaction blocks";
            return Ok(Some(Refusal::warning(State::NoTransaction, said)));
        }
        let now = self.now();
        let open = self
            .open
            .get_or_insert_with(|| Open::new((Begun::Unsaid, now), Access::Unsaid));
        open.start((queries, self.space), (self.shards, &self.locks))
            .await?;
        let transaction = match &mut open.work {
            Work::Changes(transaction) => transaction,
            Work::Reads(..) | Work::Nothing(_) => &mut aside,
        };
        entry.unless_stopped(transaction.heed(timing)).await?;
        Ok(None)
    }

    /// By when a transaction is over that may take `most`: the one that is open, or one
    /// that began `since`. One that failed is given all the time there is.
    pub(super) fn ends(&mut self, most: Option<Duration>, since: Duration) -> Option<Duration> {
        let now = self.now();
        let since = match &mut self.open {
            None => since,
            Some(open) if open.begun == Begun::Failed => return None,
            Some(open) => {
                let (was, from) = open.limit.unwrap_or((most, open.since));
                // What is set while it goes on counts from there.
                let from = if was == most { from } else { now };
                open.limit = Some((most, from));
                from
            }
        };
        most.map(|most| since.saturating_add(most))
    }

    /// What goes on while the client is waited for, if it is to ask for something.
    pub(super) fn idles(&self) -> Option<Span> {
        match self.standing() {
            Standing::Within | Standing::Failed => Some(Span::Within),
            Standing::Idle => self.is_settled().then_some(Span::Idle),
        }
    }

    /// Comes at the time of `end`, if there is one: what is to be said then.
    pub(super) fn reaches(
        &self,
        end: Option<(Duration, Span)>,
    ) -> impl Future<Output = Refusal> + Send + use<'a, S> {
        let now = self.now();
        let left = end.map(|(end, span)| (self.shards.pause(end.saturating_sub(now)), span));
        async move {
            match left {
                Some((left, span)) => {
                    left.await;
                    span.over()
                }
                None => pending().await,
            }
        }
    }

    /// What time it is.
    pub(super) fn now(&self) -> Duration {
        Duration::from_nanos(self.shards.now().nanos())
    }

    /// How `text`, which `asks` that, is answered over a connection with these
    /// `settings`. It is not asked.
    ///
    /// # Errors
    ///
    /// Why it would not be answered.
    pub(super) async fn explain(
        &mut self,
        (text, asks): (&Text, Asks),
        parameters: &BTreeMap<String, Value>,
        (company, entry): (Company, &Entry),
        settings: &Settings,
    ) -> Result<Explained, Refusal> {
        self.check()?;
        let Some(looked) = self.temporary.look(text)? else {
            return self.explained((text, asks), parameters, settings).await;
        };
        let aside = Aside::new(self, (company, entry), settings);
        apart(|| aside.explain((text, asks), &looked, parameters)).await
    }

    /// The same, of a statement that has nothing to do with temporary tables.
    async fn explained(
        &self,
        (text, asks): (&Text, Asks),
        parameters: &BTreeMap<String, Value>,
        settings: &Settings,
    ) -> Result<Explained, Refusal> {
        let parameters = &*settings.placed(self.told((text, asks), parameters, settings));
        let explained = match self.open.as_ref().map(|open| &open.work) {
            Some(Work::Changes(transaction)) => transaction.explain(text, parameters).await?,
            None | Some(Work::Nothing(_) | Work::Reads(..)) => {
                let explained = self.queries.explain(self.space, text, parameters);
                explained.await?
            }
        };
        Ok(explained)
    }

    /// Begins, ends or goes back as `session` says, which is about nothing
    /// else: what was done in a word, and what else there is to say. A
    /// transaction that does not say what it may do may do `access`.
    ///
    /// # Errors
    ///
    /// When there is nothing to do it to, or it cannot be done.
    pub(super) async fn control(
        &mut self,
        session: &Session,
        access: impl Fn(Access) -> Access,
    ) -> Result<(&'static str, Option<Refusal>), Refusal> {
        let is_way_out = matches!(
            session,
            Session::Commit(_) | Session::Rollback(_) | Session::RollbackTo(_)
        );
        if !is_way_out {
            self.check()?;
        }
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "leaph may come to read more than there is here"
        )]
        match session {
            Session::Begin(asked) => Ok(("BEGIN", self.begin(access(*asked)))),
            Session::Transaction(asked) => Ok(("SET", self.characterize(*asked)?)),
            Session::Commit(next) => {
                let follows = self.follows(*next, "COMMIT AND CHAIN")?;
                let done = self.commit().await;
                self.locks.end(Term::Transaction).await?;
                let done = done?;
                self.open = follows;
                Ok(done)
            }
            Session::Rollback(next) => {
                let follows = self.follows(*next, "ROLLBACK AND CHAIN")?;
                let open = self.open.take().filter(|open| open.begun != Begun::Unsaid);
                self.temporary.back(0);
                self.locks.end(Term::Transaction).await?;
                self.open = follows;
                Ok(("ROLLBACK", open.is_none().then(nothing_open)))
            }
            Session::Savepoint(name) => {
                self.said("SAVEPOINT")?.save(name.clone());
                Ok(("SAVEPOINT", None))
            }
            Session::RollbackTo(name) => {
                let open = self.said("ROLLBACK TO SAVEPOINT")?;
                let place = open.place(name)?;
                open.back(place);
                open.begun = Begun::Said;
                self.temporary.back(place.saturating_add(1));
                Ok(("ROLLBACK", None))
            }
            Session::Release(name) => {
                let open = self.said("RELEASE SAVEPOINT")?;
                let place = open.place(name)?;
                open.release(place);
                self.temporary.release(place.saturating_add(1));
                Ok(("RELEASE", None))
            }
            _ => Err(Refusal::new(State::Unsupported, "it is not supported yet")),
        }
    }

    /// What comes next may be [undone](Self::undo) by itself, up to where it
    /// is [left](Self::leave).
    pub(super) fn enter(&mut self) {
        let now = self.now();
        let new = || Open::new((Begun::Unsaid, now), Access::Unsaid);
        // No savepoint of a client is called so.
        self.open.get_or_insert_with(new).save(String::new());
    }

    /// What was entered last is done.
    pub(super) fn leave(&mut self) {
        if let Some(open) = &mut self.open {
            self.temporary.release(open.saves.len());
            open.release(open.saves.len().saturating_sub(1));
        }
    }

    /// Nothing is done of what was entered last.
    pub(super) fn undo(&mut self) {
        if let Some(open) = &mut self.open {
            self.temporary.back(open.saves.len());
            open.back(open.saves.len().saturating_sub(1));
        }
        self.leave();
    }

    /// Makes the changes of statements that came together, once all of
    /// them are done.
    ///
    /// # Errors
    ///
    /// Why none of them was made.
    pub(super) async fn settle(&mut self) -> Result<(), Refusal> {
        let together = self.open.take_if(|open| open.begun == Begun::Unsaid);
        match together {
            Some(open) => {
                let done = apart(|| self.end(open)).await;
                self.locks.end(Term::Transaction).await?;
                done
            }
            None if self.open.is_none() => self.locks.end(Term::Transaction).await,
            None => Ok(()),
        }
    }

    /// The `parameters` of a statement, with the numbers that it `recalls`,
    /// which the connection knows.
    ///
    /// # Errors
    ///
    /// When no sequence gave it one, or there is no such sequence.
    pub(super) async fn recall(
        &self,
        recalls: &[Recall],
        parameters: &BTreeMap<String, Value>,
    ) -> Result<BTreeMap<String, Value>, Refusal> {
        self.check()?;
        let mut told = parameters.clone();
        for Recall {
            parameter, names, ..
        } in recalls
        {
            let number = if names.is_empty() {
                self.memory.last().map(Value::Int64)
            } else {
                let found = self.sequence(names).await?;
                found.last(&self.memory)
            };
            let number = number.ok_or_else(|| {
                let of = match &**names {
                    [] => "lastval".to_owned(),
                    names => format!("currval of sequence \"{}\"", names.join(".")),
                };
                let said = format!("{of} is not yet defined in this session");
                Refusal::new(State::Unset, said)
            })?;
            let _new = told.insert(parameter.clone(), number);
        }
        Ok(told)
    }

    /// The sequence that `names` name.
    async fn sequence(&self, names: &[String]) -> Result<Found, Refusal> {
        if let Some(own) = self.temporary.sequence(names) {
            return Ok(Found::Named(own, Whose::Own));
        }
        let found = match self.open.as_ref().map(|open| &open.work) {
            Some(Work::Changes(transaction)) => transaction.sequence(names).await?,
            None | Some(Work::Nothing(_) | Work::Reads(..)) => {
                self.queries.sequence(self.space, names).await?
            }
        };
        Ok(found.map_or(Found::Unnumbered, |found| {
            Found::Named(found, Whose::Shared)
        }))
    }

    /// Knows of no number that a sequence gave.
    pub(super) fn forget_numbers(&mut self) {
        self.memory.forget();
    }

    /// Drops the temporary tables, which was asked in `company`.
    ///
    /// # Errors
    ///
    /// The transaction is then to [fail](Self::fail).
    pub(super) async fn discard(
        &mut self,
        (company, entry): (Company, &Entry),
        settings: &Settings,
    ) -> Result<(), Refusal> {
        self.check()?;
        if self.temporary.catalog().is_none() {
            return Ok(());
        }
        Aside::new(self, (company, entry), settings).clear().await
    }

    /// Does as `data` says of locks before it is asked, one after another, as
    /// long as [`Taking`] says: the `parameters` with what came of each, and
    /// what else there is to say.
    ///
    /// # Errors
    ///
    /// Why one is not held that is to be. The transaction is then to
    /// [fail](Self::fail).
    pub(super) async fn lock(
        &mut self,
        data: &Data,
        parameters: &BTreeMap<String, Value>,
        with: (&Entry, &Settings),
    ) -> Result<(BTreeMap<String, Value>, Vec<Refusal>), Refusal> {
        self.check()?;
        let locking = self.queries.locking(self.space, data.text());
        let locked = self.lock_each(data.locks(), parameters, with).await;
        match &locked {
            Ok(_) => locking.done(),
            Err(refusal) => locking.failed(refusal.state()),
        }
        locked
    }

    async fn lock_each(
        &mut self,
        locks: &[Lock],
        parameters: &BTreeMap<String, Value>,
        (entry, settings): (&Entry, &Settings),
    ) -> Result<(BTreeMap<String, Value>, Vec<Refusal>), Refusal> {
        let mut notes = Vec::new();
        let mut told = parameters.clone();
        for lock in locks {
            let keys = self.keys(lock, parameters, settings).await?;
            let stopping = (entry, settings.most(Span::Lock));
            let came = self.act(lock.act, &keys, stopping).await?;
            if came == Value::Bool(false) && matches!(lock.act, LockAct::Release(_)) {
                let said = "you don't own a lock of this kind";
                notes.push(Refusal::warning(State::Warned, said));
            }
            let _new = told.insert(lock.parameter.clone(), came);
        }
        Ok((told, notes))
    }

    /// What names `lock`, by the `parameters` of its statement.
    async fn keys(
        &self,
        lock: &Lock,
        parameters: &BTreeMap<String, Value>,
        settings: &Settings,
    ) -> Result<Vec<Value>, Refusal> {
        if self.rights != Rights::Whole {
            let said = "permission denied: a lock keeps others out, which no grant is for";
            return Err(Refusal::new(State::Forbidden, said));
        }
        if lock.keys.is_empty() {
            return Ok(Vec::new());
        }
        let text = Text::sql(lock.keys.clone()).within(settings.path());
        let placed = settings.placed(self.told((&text, Asks::of(&text)), parameters, settings));
        let answer = self.queries.ask(self.space, text, &placed).await?;
        Ok(answer.rows().first().cloned().unwrap_or_default())
    }

    /// Does `act` with the lock that `keys` name: what came of it.
    async fn act(
        &mut self,
        act: LockAct,
        keys: &[Value],
        (entry, patience): (&Entry, Option<Duration>),
    ) -> Result<Value, Refusal> {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "leaph may come to read more than there is here"
        )]
        match act {
            LockAct::Take { hold, term, turn } => {
                let Some(wish) = locks::wish(keys, hold)? else {
                    return Ok(Value::Null);
                };
                let taking = Taking::new((term, turn), (entry, patience));
                let is_taken = self.locks.take(wish, taking).await?;
                Ok(match turn {
                    Turn::Tries => Value::Bool(is_taken),
                    _ => nothing(),
                })
            }
            LockAct::Release(hold) => {
                let Some(wish) = locks::wish(keys, hold)? else {
                    return Ok(Value::Null);
                };
                let was = self.locks.give_back(wish).await?;
                self.forget();
                Ok(Value::Bool(was))
            }
            LockAct::ReleaseAll => {
                self.release().await?;
                Ok(nothing())
            }
            _ => Err(Refusal::new(State::Unsupported, "it is not supported yet")),
        }
    }

    /// Gives back all locks that the connection holds, but those of the
    /// transaction.
    ///
    /// # Errors
    ///
    /// It holds some still.
    pub(super) async fn release(&mut self) -> Result<(), Refusal> {
        self.locks.end(Term::Connection).await?;
        self.forget();
        Ok(())
    }

    /// The transaction does not go by what is held no more.
    fn forget(&mut self) {
        if let Some(open) = &mut self.open {
            open.relies.retain(|wish| self.locks.holds(*wish));
        }
    }

    /// The locks of the connection.
    pub(super) const fn locks(&mut self) -> &mut Locks<'a, S> {
        &mut self.locks
    }

    /// Says so if a statement of the transaction failed: nothing else is
    /// done in it then.
    ///
    /// # Errors
    ///
    /// That one did.
    pub(super) fn check(&self) -> Result<(), Refusal> {
        if self.standing() != Standing::Failed {
            return Ok(());
        }
        let said =
            "current transaction is aborted, commands ignored until end of transaction block";
        Err(Refusal::new(State::Failed, said))
    }

    fn begin(&mut self, access: Access) -> Option<Refusal> {
        match &mut self.open {
            Some(open) if open.begun == Begun::Unsaid => {
                open.begun = Begun::Said;
                None
            }
            Some(_) => {
                let said = "there is already a transaction in progress";
                Some(Refusal::warning(State::Within, said))
            }
            None => {
                self.open = Some(Open::new((Begun::Said, self.now()), access));
                None
            }
        }
    }

    /// The transaction may do `asked`, if that is said.
    fn characterize(&mut self, asked: Access) -> Result<Option<Refusal>, Refusal> {
        let Some(open) = &mut self.open else {
            return Ok(Some(nothing_open()));
        };
        match (&mut open.work, asked) {
            (_, Access::Unsaid)
            | (Work::Reads(..), Access::ReadOnly)
            | (Work::Changes(_), Access::ReadWrite) => Ok(None),
            (Work::Nothing(access), _) => {
                *access = asked;
                Ok(None)
            }
            (Work::Reads(..) | Work::Changes(_), _) => {
                let said = "what a transaction may do is to be said before any query";
                Err(Refusal::new(State::Within, said))
            }
        }
    }

    /// What the connection listens on.
    pub(super) const fn listens(&mut self) -> &mut Listens {
        &mut self.listens
    }

    /// Does as `word`, which came in `company`, says, once the transaction is
    /// done that it is of.
    ///
    /// # Errors
    ///
    /// When whoever asks may not do that, or nobody hears it.
    pub(super) async fn heed(&mut self, word: Word, company: Company) -> Result<(), Refusal> {
        self.check()?;
        let _voice = self.voice(std::slice::from_ref(&word)).await?;
        let is_alone = self.open.is_none() && company == Company::Alone;
        let now = self.now();
        let new = || Open::new((Begun::Unsaid, now), Access::Unsaid);
        self.open.get_or_insert_with(new).words.push(word);
        if is_alone {
            apart(|| self.settle()).await
        } else {
            Ok(())
        }
    }

    /// Who tells others of what `words` say, and whom it hears by them.
    async fn voice(&self, words: &[Word]) -> Result<Voice, Refusal> {
        // Whoever may hear nothing leaves nothing.
        if words.iter().all(|word| matches!(word, Word::Leave(_))) {
            return Ok(Voice::Asker);
        }
        Ok(self.queries.voice(self.space).await?)
    }

    /// Has others told of `notices`, which are of a transaction that is done.
    async fn say(&mut self, notices: Vec<Notice>) -> Result<(), Refusal> {
        if !notices.is_empty() {
            let voice = self.queries.voice(self.space).await?;
            let patience = self.shards.pause(ECHO);
            self.listens.tell((voice, notices), patience).await;
        }
        Ok(())
    }

    /// Makes the changes of `open`, and has others told what it says.
    async fn end(&mut self, mut open: Open<'_, S>) -> Result<(), Refusal> {
        let words = std::mem::take(&mut open.words);
        let notices = told(&words);
        let voice = self.voice(&words).await;
        // Nobody hears by words that nobody may say.
        let by = voice.as_ref().copied().unwrap_or(Voice::Asker);
        if voice.is_ok() {
            self.listens.expect(by, &words);
        }
        let done = async {
            let _voice = voice?;
            self.temporary.finish().await?;
            let said = (&self.queries, self.space, notices.clone());
            open.commit(&self.locks, said).await
        };
        let done: Result<(), Refusal> = done.await;
        if done.is_err() {
            self.temporary.back(0);
        }
        self.temporary.release(0);
        match done {
            Ok(()) => {
                self.listens.heed(by, words);
                self.say(notices).await
            }
            Err(refusal) => {
                self.listens.withdraw(by, words);
                Err(refusal)
            }
        }
    }

    async fn commit(&mut self) -> Result<(&'static str, Option<Refusal>), Refusal> {
        let Some(open) = self.open.take() else {
            return Ok(("COMMIT", Some(nothing_open())));
        };
        match open.begun {
            Begun::Failed => {
                self.temporary.back(0);
                Ok(("ROLLBACK", None))
            }
            Begun::Said => apart(|| self.end(open)).await.map(|()| ("COMMIT", None)),
            Begun::Unsaid => {
                let done = apart(|| self.end(open)).await;
                done.map(|()| ("COMMIT", Some(nothing_open())))
            }
        }
    }

    /// Nothing, if a transaction that `BEGIN` began is open and none of it
    /// failed, where `what` may be done.
    ///
    /// # Errors
    ///
    /// It is not.
    pub(super) fn within(&mut self, what: &str) -> Result<(), Refusal> {
        self.check()?;
        self.said(what).map(|_| ())
    }

    /// The transaction that follows the one that `what` ends, as `next` says.
    fn follows(&mut self, next: Next, what: &str) -> Result<Option<Open<'a, S>>, Refusal> {
        match next {
            Next::Nothing => Ok(None),
            Next::Alike => {
                let access = self.said(what)?.work.access();
                Ok(Some(Open::new((Begun::Said, self.now()), access)))
            }
        }
    }

    /// The transaction that `BEGIN` began, for `what`.
    fn said(&mut self, what: &str) -> Result<&mut Open<'a, S>, Refusal> {
        let open = self
            .open
            .as_mut()
            .filter(|open| open.begun != Begun::Unsaid);
        open.ok_or_else(|| {
            let said = format!("{what} can only be used in transaction blocks");
            Refusal::new(State::NoTransaction, said)
        })
    }
}

impl<'a, S: Shards> Open<'a, S> {
    /// One that did nothing yet `since` the Unix epoch, when it began, and may do `access`.
    const fn new((begun, since): (Begun, Duration), access: Access) -> Self {
        Self {
            begun,
            since,
            limit: None,
            work: Work::Nothing(access),
            saves: Vec::new(),
            relies: Vec::new(),
            words: Vec::new(),
        }
    }

    /// Has it read, and change if it may, what is in `space`, unless it does so
    /// already. It relies on the `locks` that are held by then.
    async fn start(
        &mut self,
        (queries, space): (&Queries<'a, S>, SpaceId),
        (shards, locks): (&S, &Locks<'a, S>),
    ) -> Result<(), Refusal> {
        let Work::Nothing(access) = self.work else {
            return Ok(());
        };
        self.work = if access == Access::ReadOnly {
            Work::Reads(shards.now(), State::ReadOnly)
        } else if queries.may_write(space).await? {
            self.relies = locks.held().collect();
            Work::Changes(Box::new(queries.begin(space)))
        } else {
            Work::Reads(shards.now(), State::Forbidden)
        };
        Ok(())
    }

    /// Keeps where it is as `name`.
    fn save(&mut self, name: String) {
        let saved = match &mut self.work {
            Work::Changes(transaction) => transaction.save(),
            // It is where a transaction begins.
            Work::Nothing(_) | Work::Reads(..) => Saved::default(),
        };
        self.saves.push((name, (saved, self.words.len())));
    }

    /// Goes back to the savepoint at `place`.
    fn back(&mut self, place: usize) {
        self.saves.truncate(place.saturating_add(1));
        let saved = self.saves.last().map(|(_, saved)| *saved);
        let (saved, words) = saved.unwrap_or_default();
        self.words.truncate(words);
        if let Work::Changes(transaction) = &mut self.work {
            transaction.back(saved);
        }
    }

    /// Forgets the savepoint at `place` and those after it.
    fn release(&mut self, place: usize) {
        let released = self.saves.split_off(place);
        if let (Work::Changes(transaction), Some((_, (saved, _)))) =
            (&mut self.work, released.first())
        {
            transaction.release(*saved);
        }
    }

    /// The place of the newest savepoint called `name`.
    fn place(&self, name: &str) -> Result<usize, Refusal> {
        let place = self.saves.iter().rposition(|(known, _)| known == name);
        place.ok_or_else(|| {
            let said = format!("savepoint \"{name}\" does not exist");
            Refusal::new(State::NoSavepoint, said)
        })
    }

    /// Makes its changes, if it still holds the `locks` that it began with, and
    /// has the committee of `space` tell `notices` with them, if one keeps it.
    async fn commit(
        self,
        locks: &Locks<'_, S>,
        (queries, space, notices): (&Queries<'a, S>, SpaceId, Vec<Notice>),
    ) -> Result<(), Refusal> {
        match self.work {
            Work::Changes(transaction) => {
                locks.check()?;
                for key in locks.keys(&self.relies) {
                    transaction.rely(&key)?;
                }
                transaction.tell(notices)?;
                transaction.commit().await?;
            }
            Work::Nothing(_) | Work::Reads(..) => apart(|| queries.tell(space, notices)).await?,
        }
        Ok(())
    }
}

fn nothing_open() -> Refusal {
    Refusal::warning(State::NoTransaction, "there is no transaction in progress")
}

/// What is told where there is nothing to say.
const fn nothing() -> Value {
    Value::Text(String::new())
}
