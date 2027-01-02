//! What one client asks and is answered.

mod block;
mod copying;
mod doing;
mod explain;
mod listen;
mod locks;
mod portal;
mod prepared;
mod settings;
mod temporary;
mod weight;

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use leaph_gql_eval::postgres::SessionZone;
use leaph_sql::{Discarded, Held, Outcome as Asking, Session, SetOf, Tending, Term, Verb};
use oleaph_client::Shards;
use oleaph_doors::Load;
use oleaph_gql::{Answer, Asks, apart, numbered};
use oleaph_query::{Broken, Fault, Known, Notice, Path, Queries, Room, Timing, Unanswered, Value};
use oleaph_shard::SpaceId;

use self::block::{Block, Company};
use self::copying::{Arriving, Batch, Copying, Stage, Then, Way};
use self::doing::Doing;
use self::explain::{Came, Explaining};
pub use self::listen::Channels;
pub(crate) use self::listen::Gathered;
use self::listen::{Listens, Word};
use self::portal::{Outcome, Portal, Turned};
use self::prepared::{Asked, Data, Giver, Prepared, unkept};
use self::settings::{Presence, Settings, Span};
use self::weight::{Statements, keep, of_answer};
use crate::cancel::{Entry, Leaving, Timer};
use crate::frame::{Formats, Kept, Message};
use crate::guests::Rights;
use crate::refusal::{Refusal, State};
use crate::reply::{Replies, Standing};
use crate::startup::Startup;

/// A connection of a client to a space.
#[derive(Debug)]
pub(crate) struct Connection<'a, S> {
    block: Block<'a, S>,
    settings: Settings,
    statements: BTreeMap<String, Arc<Prepared>>,
    portals: BTreeMap<String, Portal>,
    heeds: Heeds,
    /// The rows that the client is sending, if it was told to.
    arriving: Option<Box<Arriving>>,
    entry: Entry,
    /// Counts for its client, by others like it, what it keeps.
    load: Load,
}

/// What a connection does with the next message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Heeds {
    /// It does as it says.
    All,
    /// One before it failed: it leaves it, up to where the client begins
    /// anew.
    Sync,
}

/// Whether a connection goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum After {
    Open,
    Close,
}

impl<'a, S: Shards> Connection<'a, S> {
    /// One to `space` on `shards`, of whose catalogs some are `known` and
    /// whose clients listen on `channels`, that began as `startup` says, may do what is its `rights` and is
    /// stopped by `entry`.
    pub(crate) fn new(
        (shards, known, channels): (&'a S, Arc<Known>, Arc<Channels>),
        (space, startup, rights): (SpaceId, &Startup, Rights),
        entry: Entry,
    ) -> Self {
        let queries = Queries::knowing(shards, known).heeded(entry.key().process);
        let since = Duration::from_nanos(shards.now().nanos());
        let listens = Listens::new(channels, space, entry.key().process);
        Self {
            block: Block::new(
                (shards, space),
                (queries, rights),
                Presence::new(startup, entry.key(), since),
                listens,
            ),
            settings: Settings::default(),
            statements: BTreeMap::new(),
            portals: BTreeMap::new(),
            heeds: Heeds::All,
            arriving: None,
            entry,
            load: Load::from(None),
        }
    }

    /// Counts what it keeps for the client that `load` counts for, which is
    /// this machine otherwise.
    #[must_use]
    pub(crate) fn counted_by(mut self, load: &Load) -> Self {
        self.load = load.another();
        self.block = self.block.in_room(&Room::sharing(load.another()));
        self
    }

    /// Takes what the client asked to be `set` as it connected, and tells
    /// `replies` all that a client is told then.
    pub(crate) fn welcome(&mut self, set: Vec<(String, String)>, replies: &mut Replies) {
        replies.welcome();
        let notes = self.settings.begin(set);
        for (name, value) in self.settings.news() {
            replies.setting(name, &value);
        }
        for note in &notes {
            replies.noted(note);
        }
        replies.key(self.entry.key());
        replies.ready(self.block.standing());
    }

    /// Does as `messages` say, one after another, and tells `replies` what
    /// comes of it.
    pub(crate) async fn heed(&mut self, messages: Vec<Message>, replies: &mut Replies) -> After {
        for group in groups(messages) {
            // What it waits for is of a type too deep for one of all groups.
            let done: Pin<Box<dyn Future<Output = After> + Send + '_>> =
                apart(|| self.group(group, replies));
            if done.await == After::Close {
                return After::Close;
            }
        }
        After::Open
    }

    /// Does as the messages of `group` say, which belong together.
    async fn group(&mut self, group: Vec<Message>, replies: &mut Replies) -> After {
        let runs = group.iter();
        let runs = runs.filter(|one| matches!(one, Message::Execute { .. }));
        // Where the client did not say yet that this is all, more may come
        // that belongs to it.
        let company = match group.last() {
            Some(Message::Sync) if runs.count() <= 1 => Company::Alone,
            _ => Company::Others,
        };
        for message in group {
            if apart(|| self.one(message, company, replies)).await == After::Close {
                return After::Close;
            }
            replies.flow().await;
        }
        After::Open
    }

    /// Does as `message` says, which comes in `company`.
    ///
    /// What it waits for is boxed: whatever waits for this in turn would hold
    /// it, and without optimization move it about on its stack.
    async fn one(&mut self, message: Message, company: Company, replies: &mut Replies) -> After {
        if matches!(message, Message::Terminate) {
            return After::Close;
        }
        if let Some(arriving) = self.arriving.take() {
            return apart(|| self.arrive(arriving, message, replies)).await;
        }
        match (self.heeds, message) {
            (_, Message::Sync) => {
                self.heeds = Heeds::All;
                apart(|| self.settle(replies)).await;
            }
            // Rows were on the way when it was told not to send them.
            (_, Message::CopyData(_) | Message::CopyDone | Message::CopyFail(_))
            | (Heeds::Sync, _)
            | (Heeds::All, Message::Flush) => {}
            (Heeds::All, Message::Query(text)) => {
                let done = apart(|| self.simple(&text, replies)).await;
                return self.close(done, replies).await;
            }
            (Heeds::All, message) => {
                let done = apart(|| self.extended(message, company, replies)).await;
                return self.pass(done, replies);
            }
        }
        After::Open
    }

    /// A message came to `done`: if that is nothing, neither do those that follow.
    fn pass(&mut self, done: Result<(), Refusal>, replies: &mut Replies) -> After {
        let Err(refusal) = done else {
            return After::Open;
        };
        self.heeds = Heeds::Sync;
        self.refuse(&refusal, replies)
    }

    /// The statements of a text came to `done`: the client waits, unless it
    /// is to send rows.
    async fn close(&mut self, done: Result<(), Refusal>, replies: &mut Replies) -> After {
        if let Err(refusal) = done
            && self.refuse(&refusal, replies) == After::Close
        {
            return After::Close;
        }
        if self.arriving.is_none() {
            self.settle(replies).await;
        }
        After::Open
    }

    /// The client waits: what came together is done.
    async fn settle(&mut self, replies: &mut Replies) {
        let turned = if let Err(refusal) = self.block.settle().await {
            replies.refused(&refusal);
            Turned::Lost
        } else {
            Turned::Done
        };
        self.end(turned);
        if self.block.standing() == Standing::Idle {
            replies.told(&self.block.listens().ready());
        }
        for (name, value) in self.settings.news() {
            replies.setting(name, &value);
        }
        replies.ready(self.block.standing());
    }

    /// Forgets the portals of a transaction that is over, if it is, and
    /// `turned` out so.
    fn end(&mut self, turned: Turned) {
        if self.block.standing() == Standing::Idle {
            self.turn(turned);
        }
    }

    /// Forgets the portals that are not there once a transaction `turned` so, and
    /// what was set in it only.
    fn turn(&mut self, turned: Turned) {
        self.settings.turn(turned);
        self.portals.retain(|_, portal| portal.outlasts(turned));
    }

    /// Tells `replies` of `refusal`, with which the connection ends if it is that bad.
    fn refuse(&mut self, refusal: &Refusal, replies: &mut Replies) -> After {
        self.block.fail();
        self.end(Turned::Lost);
        replies.refused(refusal);
        if refusal.is_fatal() {
            After::Close
        } else {
            After::Open
        }
    }

    /// Runs every statement of `text`, one after another.
    async fn simple(&mut self, text: &str, replies: &mut Replies) -> Result<(), Refusal> {
        let statements = Statements::of(text, &self.block.room())?;
        if statements.len() == 0 {
            replies.empty();
        }
        let company = if statements.len() > 1 {
            Company::Others
        } else {
            Company::Alone
        };
        apart(|| self.each(statements, company, replies)).await
    }

    /// Runs `statements`, which came in one text, up to one that has the
    /// client send rows.
    async fn each(
        &mut self,
        mut statements: Statements,
        company: Company,
        replies: &mut Replies,
    ) -> Result<(), Refusal> {
        while let Some(statement) = statements.next() {
            let prepared = self.prepare(statement.text(), &[]).await;
            let prepared = prepared.map_err(|why| statement.refused(why))?;
            let values = prepared.read(Giver::Nobody, (&[], &Formats::TEXT), None)?;
            if let Some(copying) = prepared.copying() {
                let rest = Then::Statements(statements);
                let rest = apart(|| self.copy(copying, (company, rest), replies)).await?;
                match rest {
                    Some(Then::Statements(rest)) => statements = rest,
                    Some(Then::Heed) | None => return Ok(()),
                }
                continue;
            }
            let with = (Formats::TEXT, self.load.another());
            let mut portal = Portal::new(Arc::new(prepared), values, with)?;
            let run = apart(|| self.timed(&mut portal, company, replies)).await;
            run.map_err(|why| statement.refused_about(portal.words(), why))?;
            let _rows = portal.announce(replies);
            portal.send(0, self.settings.zone(), replies).await?;
        }
        Ok(())
    }

    /// Does as `message` says of what the connection keeps.
    async fn extended(
        &mut self,
        message: Message,
        company: Company,
        replies: &mut Replies,
    ) -> Result<(), Refusal> {
        match message {
            Message::Parse { name, text, kinds } => {
                if !name.is_empty() {
                    self.vacant(&name)?;
                }
                let prepared = self.prepare(&text, &kinds).await?;
                let _was = self.statements.insert(name, Arc::new(prepared));
                replies.parsed();
            }
            Message::Bind {
                portal,
                statement,
                values,
                formats,
                results,
            } => {
                let prepared = self.statement(&statement)?;
                // Another cursor may be called so now.
                let prepared = self
                    .fetching(prepared)
                    .map_or_else(|| Arc::clone(prepared), Arc::new);
                let values = prepared.read(
                    Giver::Bind(&statement),
                    (&values, &formats),
                    self.settings.zone(),
                )?;
                let bound = Portal::new(prepared, values, (results, self.load.another()))?;
                let _was = self.portals.insert(portal, bound);
                replies.bound();
            }
            Message::Describe(Kept::Statement(name)) => {
                self.statement(&name)?.describe(replies);
            }
            Message::Describe(Kept::Portal(name)) => {
                let mut portal = self.take(&name)?;
                if portal.is_vague() {
                    // What it finds says of which types its columns are.
                    let run = apart(|| self.timed(&mut portal, company, replies)).await;
                    run.map_err(Refusal::elsewhere)?;
                }
                portal.describe(replies);
                let _none = self.portals.insert(name, portal);
            }
            Message::Execute {
                portal: name,
                limit,
            } => {
                let mut portal = self.take(&name)?;
                if let Some(copying) = portal.copying() {
                    let with = (company, Then::Heed);
                    let _then = self.copy(&copying, with, replies).await?;
                    return Ok(());
                }
                let run = apart(|| self.timed(&mut portal, company, replies)).await;
                run.map_err(Refusal::elsewhere)?;
                let limit = usize::try_from(limit).unwrap_or(usize::MAX);
                portal.send(limit, self.settings.zone(), replies).await?;
                let _none = self.portals.insert(name, portal);
            }
            Message::Close(kept) => {
                match kept {
                    Kept::Statement(name) => drop(self.statements.remove(&name)),
                    Kept::Portal(name) => drop(self.portals.remove(&name)),
                }
                replies.closed();
            }
            Message::Other(tag) => {
                let said = format!("message {:?} is not expected here", char::from(tag));
                return Err(Refusal::new(State::Protocol, said));
            }
            Message::Query(_)
            | Message::Flush
            | Message::Sync
            | Message::CopyData(_)
            | Message::CopyDone
            | Message::CopyFail(_)
            | Message::Terminate => {}
        }
        Ok(())
    }

    /// What is to tell it that its client left.
    pub(crate) fn leaving(&self) -> Leaving {
        self.entry.leaving()
    }

    /// Says that it is there while it holds locks, for good.
    pub(crate) fn keep(&mut self) -> impl Future<Output = Infallible> + use<'a, S> {
        self.block.locks().keep()
    }

    /// What it hears where it listens, once there is something and it is in no
    /// transaction: whoever stops waiting loses nothing.
    pub(crate) async fn hear(&mut self) -> Gathered {
        if self.block.standing() != Standing::Idle {
            return std::future::pending().await;
        }
        self.block.listens().next().await
    }

    /// Comes once the client is waited for longer than it may be, from now on: what is to
    /// be [said](Self::tire) then.
    pub(crate) fn tires(&mut self) -> impl Future<Output = Refusal> + Send + use<'a, S> {
        let now = self.block.now();
        let end = if let Some(arriving) = &self.arriving {
            let since = arriving.since();
            self.until(since)
        } else if self.heeds == Heeds::Sync {
            None
        } else {
            let transaction = if self.block.is_settled() {
                None
            } else {
                self.transaction(now)
            };
            let idle = self.block.idles().and_then(|span| {
                let most = self.settings.most(span)?;
                Some((now.saturating_add(most), span))
            });
            first(transaction, idle)
        };
        self.block.reaches(end)
    }

    /// The client is waited for no longer, and this is `why`.
    pub(crate) async fn tire(&mut self, why: Refusal, replies: &mut Replies) -> After {
        let arriving = self.arriving.take();
        if arriving.is_none_or(|arriving| arriving.is_of_a_text()) {
            self.close(Err(why), replies).await
        } else {
            self.pass(Err(why), replies)
        }
    }

    /// Whether it lost the locks that it held, or what it was to hear, and so
    /// is to end.
    ///
    /// # Errors
    ///
    /// It did.
    pub(crate) fn check(&mut self) -> Result<(), Refusal> {
        self.block.listens().check()?;
        self.block.locks().check()
    }

    /// It is over: what it held, others may.
    pub(crate) async fn leave(&mut self) {
        self.block.locks().leave().await;
    }

    /// The one statement in `text`, whose parameters are of the types
    /// numbered `told`, as far as the client says.
    async fn prepare(&self, text: &str, told: &[u32]) -> Result<Prepared, Refusal> {
        let prepared = self
            .block
            .prepare((text, self.settings.path()), told)
            .await?;
        let prepared = match self.fetching(&prepared) {
            Some(fetching) => fetching,
            None => prepared.among(|name| self.statement(name))?,
        };
        prepared.counted(text.len(), self.load.another())
    }

    /// `prepared` with the columns of the cursor that it sends rows of, if it
    /// does and there is one.
    fn fetching(&self, prepared: &Prepared) -> Option<Prepared> {
        prepared.fetching(|name| self.portals.get(name)?.columns())
    }

    /// Nothing, unless a statement is kept as `name`.
    fn vacant(&self, name: &str) -> Result<(), Refusal> {
        if !self.statements.contains_key(name) {
            return Ok(());
        }
        let said = format!("prepared statement \"{name}\" already exists");
        Err(Refusal::new(State::DuplicateStatement, said))
    }

    /// The statement kept as `name`.
    fn statement(&self, name: &str) -> Result<&Arc<Prepared>, Refusal> {
        self.statements.get(name).ok_or_else(|| {
            let said = format!("prepared statement \"{name}\" does not exist");
            Refusal::new(State::NoStatement, said)
        })
    }

    /// The portal kept as `name`, which one that fails is no longer.
    fn take(&mut self, name: &str) -> Result<Portal, Refusal> {
        self.portals.remove(name).ok_or_else(|| {
            let said = format!("portal \"{name}\" does not exist");
            Refusal::new(State::NoPortal, said)
        })
    }

    /// Runs `portal`, unless it ran.
    async fn run(
        &mut self,
        portal: &mut Portal,
        company: Company,
        replies: &mut Replies,
    ) -> Result<(), Refusal> {
        let run = async |asked: Asked<'_>| match asked {
            Asked::Session(session) => apart(|| self.session(session, company, replies)).await,
            Asked::Execute(kept) => {
                let given = match kept.values() {
                    Some(values) => apart(|| self.row(values, company, replies)).await?,
                    None => Vec::new(),
                };
                let (data, parameters) = kept.take(&given, self.settings.zone())?;
                let parameters = numbered(parameters);
                let answer = apart(|| self.ask((data, &parameters), company, replies));
                let answer = answer.await?;
                Ok(Outcome::new(data.verb(), answer))
            }
            Asked::Declare(cursor, of) => {
                apart(|| self.declare(cursor, of, company, replies)).await?;
                Ok(Outcome::said("DECLARE CURSOR"))
            }
            Asked::Explain(explaining, of) => {
                let told = apart(|| self.explain(explaining, of, company, replies)).await?;
                Ok(Outcome::told("EXPLAIN", told))
            }
            Asked::Data(data, parameters) => {
                let answer = apart(|| self.ask((data, parameters), company, replies));
                let answer = answer.await?;
                Ok(Outcome::new(data.verb(), answer))
            }
        };
        let counted = portal.run(run).await?;
        if portal.is_change() && self.block.is_settled() {
            // It is done, and to say otherwise would have it done again.
            return Ok(());
        }
        counted
    }

    /// The same, for no longer than a statement may run.
    async fn timed(
        &mut self,
        portal: &mut Portal,
        company: Company,
        replies: &mut Replies,
    ) -> Result<(), Refusal> {
        let (timer, limit) = self.limit(self.block.now());
        timer
            .during(limit, apart(|| self.run(portal, company, replies)))
            .await
    }

    /// What stops a statement that runs `since` then, and comes when it is to.
    fn limit(
        &mut self,
        since: Duration,
    ) -> (Timer, impl Future<Output = Refusal> + Send + use<'a, S>) {
        let end = self.until(since);
        (self.entry.timer(), self.block.reaches(end))
    }

    /// When a statement is to be over that runs `since` then, and what it is that takes
    /// too long.
    fn until(&mut self, since: Duration) -> Option<(Duration, Span)> {
        let most = self.settings.most(Span::Statement);
        let statement = most.map(|most| (since.saturating_add(most), Span::Statement));
        first(self.transaction(since), statement)
    }

    /// The same of its transaction, which began `since` then if none is open.
    fn transaction(&mut self, since: Duration) -> Option<(Duration, Span)> {
        let end = self
            .block
            .ends(self.settings.most(Span::Transaction), since)?;
        Some((end, Span::Transaction))
    }

    /// Keeps the rows that `query` comes to with `parameters` as `name`.
    async fn declare(
        &mut self,
        (name, held): &(String, Held),
        (query, parameters): (&Arc<Prepared>, &BTreeMap<String, Value>),
        company: Company,
        replies: &mut Replies,
    ) -> Result<(), Refusal> {
        match held {
            Held::Within => self.block.within("DECLARE CURSOR")?,
            Held::Beyond => self.block.check()?,
        }
        if self.portals.contains_key(name) {
            let said = format!("cursor \"{name}\" already exists");
            return Err(Refusal::new(State::DuplicateCursor, said));
        }
        let data = query.about().ok_or_else(unkept)?;
        let answer = self.ask((data, parameters), company, replies).await?;
        let of = (*held, self.block.saves());
        let cursor = Portal::declared(Arc::clone(query), (answer, self.load.another()), of)?;
        let _none = self.portals.insert(name.clone(), cursor);
        Ok(())
    }

    /// What there is to tell of `data` with its parameters as `explaining`
    /// says.
    async fn explain(
        &mut self,
        explaining: Explaining,
        (data, parameters): (&Data, &BTreeMap<String, Value>),
        company: Company,
        replies: &mut Replies,
    ) -> Result<Answer, Refusal> {
        let of = (data.text(), data.asks());
        let with = (company, &self.entry);
        let explained = self.block.explain(of, parameters, with, &self.settings);
        let explained = explained.await?;
        let came = match explaining.outcome() {
            Asking::Expected => None,
            Asking::Actual => {
                let began = self.block.now();
                let answer = self.ask((data, parameters), company, replies).await?;
                let after = self.block.now().saturating_sub(began);
                Some(Came::new(&answer, after))
            }
        };
        Ok(explaining.told(&explained, came))
    }

    /// The first row that `query`, which is of the door's own, comes to.
    async fn row(
        &mut self,
        query: &str,
        company: Company,
        replies: &mut Replies,
    ) -> Result<Vec<Value>, Refusal> {
        let prepared = self.block.prepare((query, Path::default()), &[]).await?;
        let data = prepared.about().ok_or_else(unkept)?;
        let none = BTreeMap::new();
        let answer = apart(|| self.ask((data, &none), company, replies)).await?;
        Ok(answer.rows().first().cloned().unwrap_or_default())
    }

    /// Keeps `statement` as `name`, whose parameters are of the `types` that
    /// a query says, if any are told.
    async fn keep_as(
        &mut self,
        (name, types, statement): (&str, Option<&str>, &str),
        company: Company,
        replies: &mut Replies,
    ) -> Result<(), Refusal> {
        self.block.check()?;
        self.vacant(name)?;
        let types = match types {
            Some(types) => self.row(types, company, replies).await?,
            None => Vec::new(),
        };
        let types = types.iter().map(|oid| oid.to_string().parse().unwrap_or(0));
        let types: Vec<_> = types.collect();
        let prepared = self.prepare(statement, &types).await?;
        let data = prepared.about();
        let data = data.filter(|data| explain::is_planned(data.verb()));
        let _data = data.ok_or_else(unkept)?;
        let _none = self.statements.insert(name.to_owned(), Arc::new(prepared));
        Ok(())
    }

    /// Has what is `of` a query be of its `owner`, which it is if that is who
    /// the client is: all is of whoever asks, and there is no one else.
    async fn own(
        &mut self,
        (of, owner): (Option<&str>, Option<&str>),
        company: Company,
        replies: &mut Replies,
    ) -> Result<(), Refusal> {
        self.block.may(Verb::AlterTable, None).await?;
        if let Some(of) = of {
            let _it = self.row(of, company, replies).await?;
        }
        match owner {
            Some(owner) if !self.block.is_of(owner) => {
                let said = format!("role \"{owner}\" does not exist");
                Err(Refusal::new(State::NoSetting, said))
            }
            _ => Ok(()),
        }
    }

    /// The answer to `data` with its parameters, as the client is shown it.
    async fn ask(
        &mut self,
        (data, parameters): (&Data, &BTreeMap<String, Value>),
        company: Company,
        replies: &mut Replies,
    ) -> Result<Answer, Refusal> {
        let locked = if data.locks().is_empty() {
            None
        } else {
            Some(self.lock(data, parameters, replies).await?)
        };
        let parameters = locked.as_ref().unwrap_or(parameters);
        let recalled = match data.recalls() {
            [] => None,
            recalls => Some(apart(|| self.block.recall(recalls, parameters)).await?),
        };
        let parameters = recalled.as_ref().unwrap_or(parameters);
        let with = (company, &self.entry);
        let statement = (data.verb(), data.text(), data.asks());
        let asked = apart(|| self.block.ask(statement, parameters, with, &self.settings)).await;
        let answer = asked?;
        for note in answer.remarks().iter().flat_map(Refusal::remarks) {
            replies.noted(&note);
        }
        let answer = shown(answer, self.settings.zone())?;
        for (name, value, (of, term)) in data.sets(parameters) {
            if of == SetOf::Any || self.settings.get(name).is_ok() {
                self.set(name, value, term, replies)?;
            }
        }
        Ok(answer)
    }

    /// Sends the rows of `copying`, which came in `company`, and returns what
    /// comes `then`; or tells the client to send them, and does that once
    /// they came.
    async fn copy(
        &mut self,
        copying: &Copying,
        (company, then): (Company, Then),
        replies: &mut Replies,
    ) -> Result<Option<Then>, Refusal> {
        match copying.way() {
            Way::Out(data) => {
                let none = BTreeMap::new();
                let (timer, limit) = self.limit(self.block.now());
                let asked: BoxFuture<'_, _> = apart(|| self.ask((data, &none), company, replies));
                let answer = timer.during(limit, asked).await?;
                let mut load = self.load.another();
                let counted = keep(&mut load, of_answer(&answer), "the rows");
                if data.verb() == Verb::Select || !self.block.is_settled() {
                    counted?;
                }
                copying.send(&answer, self.settings.zone(), replies).await?;
                replies.done(&format!("COPY {}", answer.rows().len()));
                Ok(Some(then))
            }
            Way::In(insert) => {
                self.block.may(Verb::Insert, Some(insert)).await?;
                let with = (company, then, self.block.now());
                let arriving = Arriving::new((copying, insert), with, self.load.another())?;
                arriving.begin(replies);
                self.arriving = Some(Box::new(arriving));
                Ok(None)
            }
        }
    }

    /// Does as `message` says while rows are `arriving`.
    async fn arrive(
        &mut self,
        mut arriving: Box<Arriving>,
        message: Message,
        replies: &mut Replies,
    ) -> After {
        let is_of_a_text = arriving.is_of_a_text();
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "nothing else is expected while there are rows to come"
        )]
        let done = match message {
            // Many clients say so before they know that there are rows to send.
            Message::Flush | Message::Sync => {
                self.arriving = Some(arriving);
                return After::Open;
            }
            Message::CopyData(bytes) => {
                let pushed = arriving.push(&bytes);
                drop(bytes);
                let added = match pushed {
                    Ok(()) => self.add(&mut arriving, Stage::More).await,
                    crowded @ Err(_) => crowded,
                };
                if added.is_ok() {
                    self.arriving = Some(arriving);
                    return After::Open;
                }
                added
            }
            Message::CopyDone => self.arrived(arriving, replies).await,
            Message::CopyFail(why) => {
                let said = format!("COPY from stdin failed: {why}");
                Err(Refusal::new(State::Canceled, said))
            }
            _ => {
                let said = "unexpected message type during COPY from stdin";
                Err(Refusal::new(State::Protocol, said))
            }
        };
        if is_of_a_text {
            self.close(done, replies).await
        } else {
            self.pass(done, replies)
        }
    }

    /// Adds as many of the rows `arriving` as there are enough of, or all of
    /// them once they are over, for no longer than a statement may run.
    async fn add(&mut self, arriving: &mut Arriving, stage: Stage) -> Result<(), Refusal> {
        let (timer, limit) = self.limit(arriving.since());
        let added: BoxFuture<'_, _> = apart(|| self.add_each(arriving, stage));
        timer.during(limit, added).await
    }

    async fn add_each(&mut self, arriving: &mut Arriving, stage: Stage) -> Result<(), Refusal> {
        loop {
            let batch = arriving.read(stage, self.settings.zone())?;
            if (batch, stage) == (Batch::Part, Stage::More) {
                return Ok(());
            }
            if let Some((insert, parameters, company)) = arriving.add(batch) {
                let with = (company, &self.entry);
                let statement = (Verb::Insert, &insert, Asks::of(&insert));
                let asked = self.block.ask(statement, &parameters, with, &self.settings);
                arriving.count(asked.await?.count());
            }
            let Batch::Full = batch else {
                return Ok(());
            };
        }
    }

    /// All rows `arriving` came: they are added, or none of them is.
    async fn arrived(
        &mut self,
        mut arriving: Box<Arriving>,
        replies: &mut Replies,
    ) -> Result<(), Refusal> {
        self.add(&mut arriving, Stage::Over).await?;
        let (count, company, then) = arriving.end();
        if company == Company::Alone {
            // Several statements may have added them.
            self.block.settle().await?;
        }
        replies.done(&format!("COPY {count}"));
        match then {
            Then::Statements(rest) => self.each(rest, company, replies).await,
            Then::Heed => Ok(()),
        }
    }

    /// Does as `data` says of locks before it is asked: its `parameters` with
    /// what came of them.
    async fn lock(
        &mut self,
        data: &Data,
        parameters: &BTreeMap<String, Value>,
        replies: &mut Replies,
    ) -> Result<BTreeMap<String, Value>, Refusal> {
        let with = (&self.entry, &self.settings);
        let (told, notes) = apart(|| self.block.lock(data, parameters, with)).await?;
        for note in &notes {
            replies.noted(note);
        }
        Ok(told)
    }

    /// Does as `session` says of the connection.
    async fn session(
        &mut self,
        session: &Session,
        company: Company,
        replies: &mut Replies,
    ) -> Result<Outcome, Refusal> {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "the rest is about a transaction"
        )]
        let said = match session {
            Session::Transactions(access) => {
                self.block.check()?;
                if let Some((name, value)) = Settings::of_access(*access) {
                    self.set(name, Some(value.to_owned()), Term::Connection, replies)?;
                }
                "SET"
            }
            Session::Set { name, value, term } => {
                let is_alone = company == Company::Alone && self.block.standing() == Standing::Idle;
                if *term == Term::Transaction && is_alone {
                    let said = "SET LOCAL can only be used in transaction blocks";
                    replies.noted(&Refusal::warning(State::NoTransaction, said));
                }
                self.set(name, value.clone(), *term, replies)?;
                "SET"
            }
            Session::Reset(Some(name)) => {
                self.set(name, None, Term::Connection, replies)?;
                "RESET"
            }
            Session::Reset(None) => {
                self.block.check()?;
                self.settings.reset(self.block.saves());
                "RESET"
            }
            Session::Show(name) => {
                self.block.check()?;
                return Ok(Outcome::setting(name, self.settings.get(name)?));
            }
            Session::Discard(what) => self.discard(*what, company).await?,
            Session::Prepare {
                name,
                types,
                statement,
            } => {
                let of = (&**name, types.as_deref(), &**statement);
                self.keep_as(of, company, replies).await?;
                "PREPARE"
            }
            Session::Lock { tables } => {
                self.block.within("LOCK TABLE")?;
                let _there = self.row(tables, company, replies).await?;
                "LOCK TABLE"
            }
            Session::Constraints { named, checked } => {
                let timing = Timing::new(named.clone(), self.settings.path(), *checked);
                self.time(&timing, company, replies).await?;
                "SET CONSTRAINTS"
            }
            Session::Tend { kind, tables } => {
                let tended = (*kind, tables.as_deref());
                self.tend(tended, company, replies).await?
            }
            Session::Own { kind, of, owner } => {
                let of = (of.as_deref(), owner.as_deref());
                self.own(of, company, replies).await?;
                return Ok(Outcome::said(format!("ALTER {kind}")));
            }
            Session::Do(steps) => {
                self.steps(steps, company, replies).await?;
                "DO"
            }
            Session::Extend(name) => {
                self.block.check()?;
                there(name)?;
                "CREATE EXTENSION"
            }
            Session::Fetch { .. } | Session::Close(_) => {
                self.block.check()?;
                return self.cursor(session);
            }
            Session::Notify { channel, payload } => {
                let notice = noticed(channel, payload)?;
                self.block.heed(Word::Tell(notice), company).await?;
                "NOTIFY"
            }
            Session::Listen(channel) => {
                self.block
                    .heed(Word::Listen(channel.clone()), company)
                    .await?;
                "LISTEN"
            }
            Session::Unlisten(channel) => {
                self.block
                    .heed(Word::Leave(channel.clone()), company)
                    .await?;
                "UNLISTEN"
            }
            Session::Deallocate(name) => self.deallocate(name.as_deref())?,
            session => self.control(session, replies).await?,
        };
        Ok(Outcome::said(said))
    }

    /// Begins, ends or goes back in a transaction as `session` says: what was done
    /// in a word.
    async fn control(
        &mut self,
        session: &Session,
        replies: &mut Replies,
    ) -> Result<&'static str, Refusal> {
        let was = self.block.standing();
        let access = |asked| self.settings.access(asked);
        let (said, note) = self.block.control(session, access).await?;
        if let Some(turned) = turned(session, was, self.block.saves()) {
            self.turn(turned);
        }
        if let Some(note) = note {
            replies.noted(&note);
        }
        Ok(said)
    }

    /// Has the constraints that may wait be checked as `timing` says.
    async fn time(
        &mut self,
        timing: &Timing,
        company: Company,
        replies: &mut Replies,
    ) -> Result<(), Refusal> {
        if let Some(note) = apart(|| self.block.time(timing, company, &self.entry)).await? {
            replies.noted(&note);
        }
        Ok(())
    }

    /// Looks after what is stored, or after some `tables`, as `kind` says: what was
    /// done in a word. What a planner goes by is read as it plans, and what nobody
    /// reads any more goes by itself, so there is nothing left to do.
    async fn tend(
        &mut self,
        (kind, tables): (Tending, Option<&str>),
        company: Company,
        replies: &mut Replies,
    ) -> Result<&'static str, Refusal> {
        self.block.check()?;
        if kind == Tending::Vacuum && self.block.standing() == Standing::Within {
            let said = "VACUUM cannot run inside a transaction block";
            return Err(Refusal::new(State::Within, said));
        }
        if let Some(tables) = tables {
            let _there = self.row(tables, company, replies).await?;
        }
        Ok(match kind {
            Tending::Vacuum => "VACUUM",
            Tending::Reindex => "REINDEX",
            Tending::Analyze | _ => "ANALYZE",
        })
    }

    /// Does what `steps` say, which came in `company`: all of it, or nothing.
    async fn steps(
        &mut self,
        steps: &leaph_sql::Block,
        company: Company,
        replies: &mut Replies,
    ) -> Result<(), Refusal> {
        self.block.check()?;
        Doing::new(self, replies).all(steps).await?;
        if company == Company::Alone {
            // Several statements may have done it.
            self.block.settle().await?;
        }
        Ok(())
    }

    /// Forgets the statement kept as `name`, or all: what was done in a word.
    fn deallocate(&mut self, name: Option<&str>) -> Result<&'static str, Refusal> {
        self.block.check()?;
        let Some(name) = name else {
            self.statements.clear();
            return Ok("DEALLOCATE ALL");
        };
        let _known = self.statement(name)?;
        let _was = self.statements.remove(name);
        Ok("DEALLOCATE")
    }

    /// Leaves `what` is said of the connection as it was when it began: what was done in
    /// a word.
    async fn discard(
        &mut self,
        what: Discarded,
        company: Company,
    ) -> Result<&'static str, Refusal> {
        self.block.check()?;
        Ok(match what {
            // They are made anew wherever something changed that they go by.
            Discarded::Plans => "DISCARD PLANS",
            Discarded::Sequences => {
                self.block.forget_numbers();
                "DISCARD SEQUENCES"
            }
            Discarded::Temporary => {
                let with = (company, &self.entry);
                self.block.discard(with, &self.settings).await?;
                "DISCARD TEMP"
            }
            Discarded::All => {
                self.block.release().await?;
                self.block.heed(Word::Leave(None), company).await?;
                let with = (company, &self.entry);
                self.block.discard(with, &self.settings).await?;
                self.settings.reset(self.block.saves());
                self.statements.clear();
                self.portals.clear();
                self.block.forget_numbers();
                "DISCARD ALL"
            }
        })
    }

    /// Does as `session` says of a cursor, or of all.
    #[expect(clippy::wildcard_enum_match_arm, reason = "nothing else is of cursors")]
    fn cursor(&mut self, session: &Session) -> Result<Outcome, Refusal> {
        let done = match session {
            Session::Fetch {
                name,
                motion,
                passed,
            } => {
                let cursor = self.portals.get_mut(name);
                let fetched = cursor.and_then(|cursor| cursor.fetch(*motion, *passed));
                fetched.ok_or(name)
            }
            Session::Close(Some(name)) => {
                let closed = self.portals.remove(name);
                closed.map(|_| Outcome::said("CLOSE CURSOR")).ok_or(name)
            }
            _ => {
                self.portals.clear();
                Ok(Outcome::said("CLOSE CURSOR ALL"))
            }
        };
        done.map_err(|name| {
            let said = format!("cursor \"{name}\" does not exist");
            Refusal::new(State::NoPortal, said)
        })
    }

    /// Sets `name` to `value` for `term`, and tells `replies` what there is to say of
    /// that.
    fn set(
        &mut self,
        name: &str,
        value: Option<String>,
        term: Term,
        replies: &mut Replies,
    ) -> Result<(), Refusal> {
        self.block.check()?;
        let note = self.settings.set(name, value, (term, self.block.saves()))?;
        if let Some(note) = note {
            replies.noted(&note);
        }
        Ok(())
    }
}

/// What `NOTIFY` says: `payload` on `channel`.
fn noticed(channel: &str, payload: &str) -> Result<Notice, Unanswered> {
    let notice = Notice::new(channel.to_owned(), payload.to_owned());
    notice.map_err(|why| Broken::Fault(Fault::Untellable(why)).into())
}

/// What becomes of the portals of a transaction once `session` is done, where
/// it `was` so before and there are so many `saves` now, if anything does.
#[expect(clippy::wildcard_enum_match_arm, reason = "nothing else ends anything")]
const fn turned(session: &Session, was: Standing, saves: usize) -> Option<Turned> {
    match session {
        Session::Commit(_) => Some(match was {
            Standing::Failed => Turned::Lost,
            Standing::Idle | Standing::Within => Turned::Done,
        }),
        Session::Rollback(_) => Some(Turned::Lost),
        Session::RollbackTo(_) => Some(Turned::Back(saves)),
        Session::Release(_) => Some(Turned::Joined(saves)),
        _ => None,
    }
}

/// Nothing, if what `PostgreSQL` has in the extension called `name` is there
/// without one.
fn there(name: &str) -> Result<(), Refusal> {
    if matches!(name, "plpgsql" | "uuid-ossp" | "pgcrypto" | "vector") {
        return Ok(());
    }
    let said = format!("extension \"{name}\" is not available");
    Err(Refusal::new(State::Unsupported, said))
}

/// `answer`, its moments by clocks that are set to `zone`.
fn shown(answer: Answer, zone: Option<&SessionZone>) -> Result<Answer, Refusal> {
    let Some(zone) = zone else {
        return Ok(answer);
    };
    let shown = answer.map(|value| zone.told(value));
    shown.map_err(|why| Refusal::new(State::OutOfRange, why.to_string()))
}

/// The first of two ends, and `one` of those that come together.
fn first(
    one: Option<(Duration, Span)>,
    other: Option<(Duration, Span)>,
) -> Option<(Duration, Span)> {
    let ends = one.into_iter().chain(other);
    ends.min_by_key(|(end, _)| *end)
}

/// `messages` in groups that belong together, up to where the client waits.
fn groups(messages: Vec<Message>) -> Vec<Vec<Message>> {
    let mut groups = vec![Vec::new()];
    for message in messages {
        let is_end = message.is_end();
        if let Some(group) = groups.last_mut() {
            group.push(message);
        }
        if is_end {
            groups.push(Vec::new());
        }
    }
    groups
}
