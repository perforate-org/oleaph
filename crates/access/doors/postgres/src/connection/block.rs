//! What a connection asks as one.
//!
//! A statement by itself is a transaction of its own, which the shards
//! carry out in as few round trips as there can be. Between `BEGIN` and
//! `COMMIT`, and where a client sends several statements without waiting
//! for the first, they are one transaction together.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::time::Duration;

use leaph_sql::{Access, Lock, LockAct, Recall, Session, Term, Turn, Verb};
use oleaph_client::Shards;
use oleaph_gql::{Answer, Asks, Explained, Memory, Sequence};
use oleaph_query::{Denial, Queries, Saved, Text, Transaction, USER, Unanswered, Value};
use oleaph_shard::SpaceId;
use oleaph_storage::Deadline;
use oleaph_system::SETTINGS;

use super::listen::{Listens, Word};
use super::locks::{self, Locks, Taking, Wish};
use super::prepared::{Data, Prepared, Tables};
use super::settings::Settings;
use crate::cancel::Entry;
use crate::guests::Rights;
use crate::refusal::{Refusal, State};
use crate::reply::Standing;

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
    Named(Sequence),
    /// A column that nothing numbers.
    Unnumbered,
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
    session: BTreeMap<String, Value>,
    open: Option<Open<'a, S>>,
    locks: Locks<'a, S>,
    listens: Listens,
}

/// A transaction that is not over.
#[derive(Debug)]
struct Open<'a, S> {
    begun: Begun,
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
        session: BTreeMap<String, Value>,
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
        }
    }

    /// Whether the client is who is called `name`.
    pub(super) fn is_of(&self, name: &str) -> bool {
        matches!(self.session.get(USER), Some(Value::Text(user)) if user == name)
    }

    /// The one statement in `text`, as [`Prepared::of`].
    ///
    /// # Errors
    ///
    /// When there are more, or it means nothing.
    pub(super) async fn prepare(&self, text: &str, told: &[u32]) -> Result<Prepared, Refusal> {
        let tables = match self.open.as_ref().map(|open| &open.work) {
            Some(Work::Changes(transaction)) => Tables::Within(transaction),
            None | Some(Work::Nothing(_) | Work::Reads(..)) => {
                Tables::Of(&self.queries, self.space)
            }
        };
        Prepared::of(tables, text, told).await
    }

    /// How it is, as the client is told.
    pub(super) fn standing(&self) -> Standing {
        match self.open.as_ref().map(|open| open.begun) {
            None | Some(Begun::Unsaid) => Standing::Idle,
            Some(Begun::Said) => Standing::Within,
            Some(Begun::Failed) => Standing::Failed,
        }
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
            } else {
                open.begun = Begun::Failed;
            }
        }
    }

    /// `parameters`, and what there is to know of the connection, which has these
    /// `settings`, for a statement that `asks` that.
    fn told<'p>(
        &self,
        asks: Asks,
        parameters: &'p BTreeMap<String, Value>,
        settings: &Settings,
    ) -> Cow<'p, BTreeMap<String, Value>> {
        if asks == Asks::Nothing {
            return Cow::Borrowed(parameters);
        }
        let mut told = parameters.clone();
        told.extend(self.session.clone());
        let _was = told.insert(SETTINGS.to_owned(), settings.all());
        Cow::Owned(told)
    }

    /// Nothing, unless a statement that is to do `verb` to the data is refused
    /// whatever else it says.
    ///
    /// # Errors
    ///
    /// Why it is.
    pub(super) async fn may(&self, verb: Verb) -> Result<(), Refusal> {
        self.check()?;
        self.locks.check()?;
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
        let parameters = &*settings.placed(self.told(asks, parameters, settings));
        let queries = &self.queries;
        if self.open.is_none() && company == Company::Alone {
            let asked = queries.ask(self.space, text.clone(), parameters);
            let answer = if verb == Verb::Select {
                // It may change something on the way to its rows.
                entry.unless_stopped(asked).await?
            } else {
                asked.await?
            };
            self.listens.heed(told(&answer).collect());
            return Ok(answer);
        }
        let open = self
            .open
            .get_or_insert_with(|| Open::new(Begun::Unsaid, Access::Unsaid));
        if let Work::Nothing(access) = open.work {
            open.work = if access == Access::ReadOnly {
                Work::Reads(self.shards.now(), State::ReadOnly)
            } else if queries.may_write(self.space).await? {
                open.relies = self.locks.held().collect();
                Work::Changes(Box::new(Transaction::new(queries, self.space)))
            } else {
                Work::Reads(self.shards.now(), State::Forbidden)
            };
        }
        match &mut open.work {
            Work::Changes(transaction) => {
                let asked = transaction.ask(text.clone(), parameters);
                let answer = entry.unless_stopped(asked).await?;
                // Whoever said `BEGIN` may go back to a savepoint and on from there.
                if open.begun != Begun::Unsaid {
                    entry.unless_stopped(transaction.claim()).await?;
                }
                open.words.extend(told(&answer));
                Ok(answer)
            }
            Work::Reads(moment, _) if verb == Verb::Select => {
                let at = (self.space, *moment);
                let asked = queries.read_at(at, text.clone(), parameters);
                entry.unless_stopped(asked).await
            }
            work @ (Work::Reads(..) | Work::Nothing(_)) => Err(work.may_not(verb)),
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
        &self,
        (text, asks): (&Text, Asks),
        parameters: &BTreeMap<String, Value>,
        settings: &Settings,
    ) -> Result<Explained, Refusal> {
        self.check()?;
        let parameters = &*settings.placed(self.told(asks, parameters, settings));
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
            Session::Commit | Session::Rollback | Session::RollbackTo(_)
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
            Session::Commit => {
                let done = self.commit().await;
                self.locks.end(Term::Transaction).await?;
                done
            }
            Session::Rollback => {
                let open = self.open.take().filter(|open| open.begun != Begun::Unsaid);
                self.locks.end(Term::Transaction).await?;
                Ok(("ROLLBACK", open.is_none().then(nothing_open)))
            }
            Session::Savepoint(name) => {
                let open = self.said("SAVEPOINT")?;
                let saved = match &mut open.work {
                    Work::Changes(transaction) => transaction.save(),
                    // It is where a transaction begins.
                    Work::Nothing(_) | Work::Reads(..) => Saved::default(),
                };
                open.saves.push((name.clone(), (saved, open.words.len())));
                Ok(("SAVEPOINT", None))
            }
            Session::RollbackTo(name) => {
                let open = self.said("ROLLBACK TO SAVEPOINT")?;
                let place = open.place(name)?;
                open.saves.truncate(place.saturating_add(1));
                let saved = open.saves.last().map(|(_, saved)| *saved);
                let (saved, words) = saved.unwrap_or_default();
                open.words.truncate(words);
                if let Work::Changes(transaction) = &mut open.work {
                    transaction.back(saved);
                }
                open.begun = Begun::Said;
                Ok(("ROLLBACK", None))
            }
            Session::Release(name) => {
                let open = self.said("RELEASE SAVEPOINT")?;
                let place = open.place(name)?;
                let released = open.saves.split_off(place);
                if let (Work::Changes(transaction), Some((_, (saved, _)))) =
                    (&mut open.work, released.first())
                {
                    transaction.release(*saved);
                }
                Ok(("RELEASE", None))
            }
            _ => Err(Refusal::new(State::Unsupported, "it is not supported yet")),
        }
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
                let done = self.end(open).await;
                self.locks.end(Term::Transaction).await?;
                done
            }
            None if self.open.is_none() => self.locks.end(Term::Transaction).await,
            None => Ok(()),
        }
    }

    /// The `parameters` of a statement, with the numbers that it `recalls`,
    /// which the connection has in `memory`.
    ///
    /// # Errors
    ///
    /// When no sequence gave it one, or there is no such sequence.
    pub(super) async fn recall(
        &self,
        recalls: &[Recall],
        parameters: &BTreeMap<String, Value>,
        memory: &Memory,
    ) -> Result<BTreeMap<String, Value>, Refusal> {
        self.check()?;
        let mut told = parameters.clone();
        for Recall {
            parameter, names, ..
        } in recalls
        {
            let number = if names.is_empty() {
                memory.last().map(Value::Int64)
            } else {
                match self.sequence(names).await? {
                    Found::Named(sequence) => memory.current(&sequence).map(Value::Int64),
                    Found::Unnumbered => Some(Value::Null),
                }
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
        let found = match self.open.as_ref().map(|open| &open.work) {
            Some(Work::Changes(transaction)) => transaction.sequence(names).await?,
            None | Some(Work::Nothing(_) | Work::Reads(..)) => {
                self.queries.sequence(self.space, names).await?
            }
        };
        Ok(found.map_or(Found::Unnumbered, Found::Named))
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
            let stopping = (entry, settings.patience());
            let came = self.act(lock.act, &keys, stopping).await?;
            if came == Value::Bool(false) && matches!(lock.act, LockAct::Release(_)) {
                let said = "you don't own a lock of this kind";
                notes.push(Refusal::warning(State::Unowned, said));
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
        let text = Text::sql(lock.keys.clone());
        let placed = settings.placed(self.told(Asks::of(&text), parameters, settings));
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
                self.open = Some(Open::new(Begun::Said, access));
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
    pub(super) fn heed(&mut self, word: Word, company: Company) -> Result<(), Refusal> {
        self.check()?;
        // Whoever may hear nothing leaves nothing.
        if !matches!(word, Word::Leave(_)) {
            self.queries.may_notify(self.space)?;
        }
        if self.open.is_none() && company == Company::Alone {
            self.listens.heed(vec![word]);
        } else {
            let new = || Open::new(Begun::Unsaid, Access::Unsaid);
            self.open.get_or_insert_with(new).words.push(word);
        }
        Ok(())
    }

    /// Makes the changes of `open`, and then says what it has others told.
    async fn end(&self, open: Open<'_, S>) -> Result<(), Refusal> {
        let words = open.commit(&self.locks).await?;
        self.listens.heed(words);
        Ok(())
    }

    async fn commit(&mut self) -> Result<(&'static str, Option<Refusal>), Refusal> {
        let Some(open) = self.open.take() else {
            return Ok(("COMMIT", Some(nothing_open())));
        };
        match open.begun {
            Begun::Failed => Ok(("ROLLBACK", None)),
            Begun::Said => self.end(open).await.map(|()| ("COMMIT", None)),
            Begun::Unsaid => {
                let done = self.end(open).await;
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

impl<S: Shards> Open<'_, S> {
    /// One that did nothing yet and may do `access`.
    const fn new(begun: Begun, access: Access) -> Self {
        Self {
            begun,
            work: Work::Nothing(access),
            saves: Vec::new(),
            relies: Vec::new(),
            words: Vec::new(),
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

    /// Makes its changes, if it still holds the `locks` that it began with:
    /// what is to be done about channels then.
    async fn commit(self, locks: &Locks<'_, S>) -> Result<Vec<Word>, Refusal> {
        match self.work {
            Work::Changes(transaction) => {
                locks.check()?;
                for key in locks.keys(&self.relies) {
                    transaction.rely(&key)?;
                }
                transaction.commit().await?;
            }
            Work::Nothing(_) | Work::Reads(..) => {}
        }
        Ok(self.words)
    }
}

/// The words by which others are told of what `answer` has them told.
fn told(answer: &Answer) -> impl Iterator<Item = Word> {
    answer.notices().iter().cloned().map(Word::Tell)
}

fn nothing_open() -> Refusal {
    Refusal::warning(State::NoTransaction, "there is no transaction in progress")
}

/// What is told where there is nothing to say.
const fn nothing() -> Value {
    Value::Text(String::new())
}
