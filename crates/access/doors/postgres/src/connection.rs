//! What one client asks and is answered.

mod block;
mod locks;
mod portal;
mod prepared;
mod settings;

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::Arc;

use leaph_gql_eval::postgres::SessionZone;
use leaph_sql::{Lock, Session};
use oleaph_client::Shards;
use oleaph_gql::Answer;
use oleaph_query::{Known, Queries, Value};
use oleaph_shard::NamespaceId;

use self::block::{Block, Company};
use self::portal::{Outcome, Portal};
use self::prepared::{Asked, Prepared};
use self::settings::{Heard, Settings, session};
use crate::cancel::Entry;
use crate::frame::{Formats, Kept, Message};
use crate::guests::Rights;
use crate::refusal::{Refusal, State};
use crate::reply::{Replies, Standing};
use crate::startup::Startup;

/// A connection of a client to a namespace.
#[derive(Debug)]
pub(crate) struct Connection<'a, S> {
    block: Block<'a, S>,
    settings: Settings,
    statements: BTreeMap<String, Arc<Prepared>>,
    portals: BTreeMap<String, Portal>,
    heeds: Heeds,
    entry: Entry,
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
    /// One to `namespace` on `shards`, of whose catalogs some are `known`,
    /// that began as `startup` says, may do what is its `rights` and is
    /// stopped by `entry`.
    pub(crate) fn new(
        (shards, known): (&'a S, Arc<Known>),
        (namespace, startup, rights): (NamespaceId, &Startup, Rights),
        entry: Entry,
    ) -> Self {
        let queries = Queries::knowing(shards, known);
        Self {
            block: Block::new((shards, namespace), (queries, rights), session(startup)),
            settings: Settings::default(),
            statements: BTreeMap::new(),
            portals: BTreeMap::new(),
            heeds: Heeds::All,
            entry,
        }
    }

    /// Takes what the client asked to be `set` as it connected, and tells
    /// `replies` all that a client is told then.
    pub(crate) fn welcome(&mut self, set: Vec<(String, String)>, replies: &mut Replies) {
        replies.welcome();
        let mut notes = Vec::new();
        for (name, value) in set {
            match self.settings.set(&name, Some(value)) {
                Ok(Heard::Idle(note)) => notes.push(note),
                Ok(Heard::Quiet | Heard::Changed(..)) => {}
                Err(refusal) => notes.push(refusal.into_warning()),
            }
        }
        for (name, value) in self.settings.told() {
            replies.setting(name, value);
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
            if self.group(group, replies).await == After::Close {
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
            if self.one(message, company, replies).await == After::Close {
                return After::Close;
            }
        }
        After::Open
    }

    /// Does as `message` says, which comes in `company`.
    async fn one(&mut self, message: Message, company: Company, replies: &mut Replies) -> After {
        match (self.heeds, message) {
            (_, Message::Terminate) => return After::Close,
            (_, Message::Sync) => {
                self.heeds = Heeds::All;
                self.settle(replies).await;
            }
            (Heeds::Sync, _) | (Heeds::All, Message::Flush) => {}
            (Heeds::All, Message::Query(text)) => {
                if let Err(refusal) = self.simple(&text, replies).await {
                    self.refuse(&refusal, replies);
                }
                self.settle(replies).await;
            }
            (Heeds::All, message) => {
                if let Err(refusal) = self.extended(message, company, replies).await {
                    self.refuse(&refusal, replies);
                    self.heeds = Heeds::Sync;
                }
            }
        }
        After::Open
    }

    /// The client waits: what came together is done.
    async fn settle(&mut self, replies: &mut Replies) {
        if let Err(refusal) = self.block.settle().await {
            replies.refused(&refusal);
        }
        self.end();
        replies.ready(self.block.standing());
    }

    /// Forgets the portals of a transaction that is over.
    fn end(&mut self) {
        if self.block.standing() == Standing::Idle {
            self.portals.clear();
        }
    }

    fn refuse(&mut self, refusal: &Refusal, replies: &mut Replies) {
        self.block.fail();
        replies.refused(refusal);
    }

    /// Runs every statement of `text`, one after another.
    async fn simple(&mut self, text: &str, replies: &mut Replies) -> Result<(), Refusal> {
        let statements = leaph_sql::split(text)?;
        if statements.is_empty() {
            replies.empty();
        }
        let company = if statements.len() > 1 {
            Company::Others
        } else {
            Company::Alone
        };
        for statement in statements {
            let prepared = self.block.prepare(statement, &[]).await?;
            let values = prepared.read(&[], &Formats::TEXT, None)?;
            let mut portal = Portal::new(Arc::new(prepared), values, Formats::TEXT);
            self.run(&mut portal, company, replies).await?;
            let _rows = portal.announce(replies);
            portal.send(0, replies)?;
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
                if !name.is_empty() && self.statements.contains_key(&name) {
                    let said = format!("prepared statement \"{name}\" already exists");
                    return Err(Refusal::new(State::DuplicateStatement, said));
                }
                let prepared = self.block.prepare(&text, &kinds).await?;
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
                let prepared = Arc::clone(self.statement(&statement)?);
                let values = prepared.read(&values, &formats, self.settings.zone())?;
                let bound = Portal::new(prepared, values, results);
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
                    self.run(&mut portal, company, replies).await?;
                }
                portal.describe(replies);
                let _none = self.portals.insert(name, portal);
            }
            Message::Execute {
                portal: name,
                limit,
            } => {
                let mut portal = self.take(&name)?;
                self.run(&mut portal, company, replies).await?;
                let limit = usize::try_from(limit).unwrap_or(usize::MAX);
                portal.send(limit, replies)?;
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
            Message::Query(_) | Message::Flush | Message::Sync | Message::Terminate => {}
        }
        Ok(())
    }

    /// Says that it is there while it holds locks, for good.
    pub(crate) fn keep(&mut self) -> impl Future<Output = Infallible> + use<'a, S> {
        self.block.locks().keep()
    }

    /// Whether it lost the locks that it held, and so is to end.
    ///
    /// # Errors
    ///
    /// It did.
    pub(crate) fn check(&mut self) -> Result<(), Refusal> {
        self.block.locks().check()
    }

    /// It is over: what it held, others may.
    pub(crate) async fn leave(&mut self) {
        self.block.locks().leave().await;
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
            Asked::Session(session) => self.session(session, replies).await,
            Asked::Data(data, parameters) => {
                let locked = match data.locks() {
                    [] => None,
                    locks => Some(self.lock(locks, parameters, replies).await?),
                };
                let parameters = locked.as_ref().unwrap_or(parameters);
                let with = (company, &self.entry);
                let statement = (data.verb(), data.text());
                let answer = self
                    .block
                    .ask(statement, parameters, with, &self.settings)
                    .await?;
                let answer = shown(answer, self.settings.zone())?;
                for (name, value) in data.sets(parameters) {
                    self.set(name, value, replies)?;
                }
                Ok(Outcome::new(data.verb(), answer))
            }
        };
        portal.run(run).await
    }

    /// Does as `locks` say before what they are of is asked: its `parameters`
    /// with what came of them.
    async fn lock(
        &mut self,
        locks: &[Lock],
        parameters: &BTreeMap<String, Value>,
        replies: &mut Replies,
    ) -> Result<BTreeMap<String, Value>, Refusal> {
        let with = (&self.entry, &self.settings);
        let (told, notes) = Box::pin(self.block.lock(locks, parameters, with)).await?;
        for note in &notes {
            replies.noted(note);
        }
        Ok(told)
    }

    /// Does as `session` says of the connection.
    async fn session(
        &mut self,
        session: &Session,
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
                    self.set(name, Some(value.to_owned()), replies)?;
                }
                "SET"
            }
            Session::Set { name, value } => {
                self.set(name, value.clone(), replies)?;
                "SET"
            }
            Session::Reset(Some(name)) => {
                self.set(name, None, replies)?;
                "RESET"
            }
            Session::Reset(None) => {
                self.block.check()?;
                self.settings.reset();
                "RESET"
            }
            Session::Show(name) => {
                self.block.check()?;
                return Ok(Outcome::setting(name, self.settings.get(name)?));
            }
            Session::Discard => {
                self.block.check()?;
                self.block.release().await?;
                self.settings.reset();
                self.statements.clear();
                self.portals.clear();
                "DISCARD ALL"
            }
            // There are none, and nothing else is told than what is asked.
            Session::Close(None) => {
                self.block.check()?;
                "CLOSE CURSOR ALL"
            }
            Session::Close(Some(name)) => {
                self.block.check()?;
                let said = format!("cursor \"{name}\" does not exist");
                return Err(Refusal::new(State::NoPortal, said));
            }
            Session::Unlisten(_) => {
                self.block.check()?;
                "UNLISTEN"
            }
            Session::Deallocate(None) => {
                self.block.check()?;
                self.statements.clear();
                "DEALLOCATE ALL"
            }
            Session::Deallocate(Some(name)) => {
                self.block.check()?;
                let _known = self.statement(name)?;
                let _was = self.statements.remove(name);
                "DEALLOCATE"
            }
            session => {
                let access = |asked| self.settings.access(asked);
                let (said, note) = self.block.control(session, access).await?;
                if let Some(note) = note {
                    replies.noted(&note);
                }
                said
            }
        };
        Ok(Outcome::said(said))
    }

    /// Sets `name` to `value`, and tells `replies` what there is to say of
    /// that.
    fn set(
        &mut self,
        name: &str,
        value: Option<String>,
        replies: &mut Replies,
    ) -> Result<(), Refusal> {
        self.block.check()?;
        match self.settings.set(name, value)? {
            Heard::Quiet => {}
            Heard::Changed(name, value) => replies.setting(name, &value),
            Heard::Idle(note) => replies.noted(&note),
        }
        Ok(())
    }
}

/// `answer`, its moments by clocks that are set to `zone`.
fn shown(answer: Answer, zone: Option<&SessionZone>) -> Result<Answer, Refusal> {
    let Some(zone) = zone else {
        return Ok(answer);
    };
    let shown = answer.map(|value| zone.told(value));
    shown.map_err(|why| Refusal::new(State::OutOfRange, why.to_string()))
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
