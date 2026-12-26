//! What a connection asks as one.
//!
//! A statement by itself is a transaction of its own, which the shards
//! carry out in as few round trips as there can be. Between `BEGIN` and
//! `COMMIT`, and where a client sends several statements without waiting
//! for the first, they are one transaction together.

use std::borrow::Cow;
use std::collections::BTreeMap;

use leaph_sql::{Access, Session, Verb};
use oleaph_client::Shards;
use oleaph_gql::{Answer, Parsed, Shape};
use oleaph_query::{Queries, Reads, Saved, Text, Transaction, Unanswered, Value};
use oleaph_shard::NamespaceId;
use oleaph_storage::Deadline;
use oleaph_system::SETTINGS;

use super::prepared::Prepared;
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

/// The transaction that a connection is in, if any.
#[derive(Debug)]
pub(super) struct Block<'a, S> {
    shards: &'a S,
    client: Client<'a, S>,
    namespace: NamespaceId,
    /// What statements are told that ask about the connection.
    session: BTreeMap<String, Value>,
    open: Option<Open<'a, S>>,
}

/// The queries that a client may ask.
#[derive(Debug)]
pub(super) enum Client<'a, S> {
    /// Any.
    Whole(Queries<'a, S>),
    /// Those that change nothing, of what it was granted to see.
    Reads(Reads<'a, S>),
}

impl<S: Shards> Client<'_, S> {
    /// As [`Queries::shape`], as far as the client sees what is declared.
    pub(super) async fn shape(
        &self,
        namespace: NamespaceId,
        parsed: &Parsed,
    ) -> Result<Shape, Unanswered> {
        match self {
            Self::Whole(queries) => queries.shape(namespace, parsed).await,
            Self::Reads(reads) => reads.shape(namespace, parsed).await,
        }
    }

    /// The answer to `text`, which only reads.
    async fn read(
        &self,
        namespace: NamespaceId,
        text: Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        match self {
            Self::Whole(queries) => queries.read(namespace, text, parameters).await,
            Self::Reads(reads) => reads.read(namespace, text, parameters).await,
        }
    }

    /// The same, as of a moment.
    async fn read_at(
        &self,
        at: (NamespaceId, Deadline),
        text: Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        match self {
            Self::Whole(queries) => queries.read_at(at, text, parameters).await,
            Self::Reads(reads) => reads.read_at(at, text, parameters).await,
        }
    }
}

/// A transaction that is not over.
#[derive(Debug)]
struct Open<'a, S> {
    begun: Begun,
    work: Work<'a, S>,
    /// Where it can go back to, by name, the newest last.
    saves: Vec<(String, Saved)>,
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
    /// It reads, all of it as of one moment.
    Reads(Deadline),
    /// It reads, and it may change what it reads.
    Changes(Box<Transaction<'a, S>>),
}

impl<'a, S: Shards> Block<'a, S> {
    /// None yet, of a connection to `namespace` on `shards`, which asks those
    /// of `queries` that it has `rights` to. What is asked about the
    /// connection, `session` says.
    pub(super) fn new(
        (shards, namespace): (&'a S, NamespaceId),
        (queries, rights): (Queries<'a, S>, Rights),
        session: BTreeMap<String, Value>,
    ) -> Self {
        Self {
            shards,
            client: match rights {
                Rights::Whole => Client::Whole(queries),
                Rights::Reads(who) => Client::Reads(Reads::new(queries, who)),
            },
            namespace,
            session,
            open: None,
        }
    }

    /// The one statement in `text`, as [`Prepared::of`].
    ///
    /// # Errors
    ///
    /// When there are more, or it means nothing.
    pub(super) async fn prepare(&self, text: &str, told: &[u32]) -> Result<Prepared, Refusal> {
        Prepared::of((&self.client, self.namespace), text, told).await
    }

    /// How it is, as the client is told.
    pub(super) fn standing(&self) -> Standing {
        match self.open.as_ref().map(|open| open.begun) {
            None | Some(Begun::Unsaid) => Standing::Idle,
            Some(Begun::Said) => Standing::Within,
            Some(Begun::Failed) => Standing::Failed,
        }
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

    /// `parameters`, and what `text` may ask about the connection, which has
    /// these `settings`.
    fn told<'p>(
        &self,
        text: &Text,
        parameters: &'p BTreeMap<String, Value>,
        settings: &Settings,
    ) -> Cow<'p, BTreeMap<String, Value>> {
        if !text.may_ask_the_session() {
            return Cow::Borrowed(parameters);
        }
        let mut told = parameters.clone();
        told.extend(self.session.clone());
        let _was = told.insert(SETTINGS.to_owned(), settings.all());
        Cow::Owned(told)
    }

    /// The answer to `text`, which is to do `verb`, over a connection with
    /// these `settings`.
    ///
    /// # Errors
    ///
    /// Why there is none. The transaction is then to [fail](Self::fail).
    pub(super) async fn ask(
        &mut self,
        (verb, text): (Verb, &Text),
        parameters: &BTreeMap<String, Value>,
        (company, entry): (Company, &Entry),
        settings: &Settings,
    ) -> Result<Answer, Refusal> {
        self.check()?;
        let parameters = &*self.told(text, parameters, settings);
        let does = Does::of(verb);
        if does != Does::Read && matches!(self.client, Client::Reads(_)) {
            let said =
                format!("permission denied: you may read here, and {verb} changes something");
            return Err(Refusal::new(State::Forbidden, said));
        }
        if does == Does::Declare {
            // It goes by itself, after what came with it before.
            self.settle().await?;
        }
        if self.open.is_none() && (company == Company::Alone || does == Does::Declare) {
            return match &self.client {
                Client::Whole(queries) if does != Does::Read => {
                    let asked = queries.ask(self.namespace, text.clone(), parameters);
                    Ok(asked.await?)
                }
                Client::Whole(_) | Client::Reads(_) => {
                    let asked = self.client.read(self.namespace, text.clone(), parameters);
                    entry.unless_stopped(asked).await
                }
            };
        }
        let open = self
            .open
            .get_or_insert_with(|| Open::new(Begun::Unsaid, Access::Unsaid));
        if let Work::Nothing(access) = open.work {
            open.work = match &self.client {
                Client::Whole(queries) if access != Access::ReadOnly => {
                    Work::Changes(Box::new(Transaction::new(queries, self.namespace)))
                }
                Client::Whole(_) | Client::Reads(_) => Work::Reads(self.shards.now()),
            };
        }
        match &mut open.work {
            Work::Changes(transaction) => {
                let asked = transaction.ask(text.clone(), parameters);
                entry.unless_stopped(asked).await
            }
            Work::Reads(moment) if does == Does::Read => {
                let at = (self.namespace, *moment);
                let asked = self.client.read_at(at, text.clone(), parameters);
                entry.unless_stopped(asked).await
            }
            Work::Reads(_) | Work::Nothing(_) => {
                let said = format!("cannot execute {verb} in a read-only transaction");
                Err(Refusal::new(State::ReadOnly, said))
            }
        }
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
            Session::Commit => self.commit().await,
            Session::Rollback => {
                let open = self.open.take().filter(|open| open.begun != Begun::Unsaid);
                Ok(("ROLLBACK", open.is_none().then(nothing_open)))
            }
            Session::Savepoint(name) => {
                let open = self.said("SAVEPOINT")?;
                let saved = match &mut open.work {
                    Work::Changes(transaction) => transaction.save(),
                    // It is where a transaction begins.
                    Work::Nothing(_) | Work::Reads(_) => Saved::default(),
                };
                open.saves.push((name.clone(), saved));
                Ok(("SAVEPOINT", None))
            }
            Session::RollbackTo(name) => {
                let open = self.said("ROLLBACK TO SAVEPOINT")?;
                let place = open.place(name)?;
                open.saves.truncate(place.saturating_add(1));
                let saved = open.saves.last().map(|(_, saved)| *saved);
                if let Work::Changes(transaction) = &mut open.work {
                    transaction.back(saved.unwrap_or_default());
                }
                open.begun = Begun::Said;
                Ok(("ROLLBACK", None))
            }
            Session::Release(name) => {
                let open = self.said("RELEASE SAVEPOINT")?;
                let place = open.place(name)?;
                let released = open.saves.split_off(place);
                if let (Work::Changes(transaction), Some((_, saved))) =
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
            Some(open) => open.commit().await,
            None => Ok(()),
        }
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
            | (Work::Reads(_), Access::ReadOnly)
            | (Work::Changes(_), Access::ReadWrite) => Ok(None),
            (Work::Nothing(access), _) => {
                *access = asked;
                Ok(None)
            }
            (Work::Reads(_) | Work::Changes(_), _) => {
                let said = "what a transaction may do is to be said before any query";
                Err(Refusal::new(State::Within, said))
            }
        }
    }

    async fn commit(&mut self) -> Result<(&'static str, Option<Refusal>), Refusal> {
        let Some(open) = self.open.take() else {
            return Ok(("COMMIT", Some(nothing_open())));
        };
        match open.begun {
            Begun::Failed => Ok(("ROLLBACK", None)),
            Begun::Said => open.commit().await.map(|()| ("COMMIT", None)),
            Begun::Unsaid => {
                let done = open.commit().await;
                done.map(|()| ("COMMIT", Some(nothing_open())))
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

impl<S: Shards> Open<'_, S> {
    /// One that did nothing yet and may do `access`.
    const fn new(begun: Begun, access: Access) -> Self {
        Self {
            begun,
            work: Work::Nothing(access),
            saves: Vec::new(),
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

    async fn commit(self) -> Result<(), Refusal> {
        match self.work {
            Work::Changes(transaction) => Ok(transaction.commit().await?),
            Work::Nothing(_) | Work::Reads(_) => Ok(()),
        }
    }
}

/// What a statement does to the data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Does {
    Read,
    Write,
    /// It says what there may be.
    Declare,
}

impl Does {
    const fn of(verb: Verb) -> Self {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "what leaph comes to read more of declares something"
        )]
        match verb {
            Verb::Select => Self::Read,
            Verb::Insert | Verb::Update | Verb::Delete => Self::Write,
            _ => Self::Declare,
        }
    }
}

fn nothing_open() -> Refusal {
    Refusal::warning(State::NoTransaction, "there is no transaction in progress")
}
