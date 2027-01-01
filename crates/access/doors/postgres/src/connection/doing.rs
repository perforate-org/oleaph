//! What `DO` has a connection do: statements one after another, some only
//! where something holds, or where another failed.

use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::Arc;

use leaph_sql::{Block as Steps, Level, Session, Step, Tending};
use oleaph_client::Shards;
use oleaph_gql::apart;
use oleaph_query::Value;

use super::Connection;
use super::block::Company;
use super::portal::{Portal, Turned};
use super::prepared::{Asked, Giver};
use super::weight::Statements;
use crate::frame::Formats;
use crate::refusal::{Refusal, State};
use crate::reply::Replies;

/// What a step waits for: steps are within steps.
type Done<'d> = Pin<Box<dyn Future<Output = Result<(), Refusal>> + Send + 'd>>;

/// A connection that does the steps of `DO`, all of them in one transaction.
pub(super) struct Doing<'c, 'a, S> {
    connection: &'c mut Connection<'a, S>,
    replies: &'c mut Replies,
}

impl<'c, 'a, S: Shards> Doing<'c, 'a, S> {
    /// That `connection` does something, and tells `replies` what there is to
    /// say meanwhile.
    pub(super) const fn new(
        connection: &'c mut Connection<'a, S>,
        replies: &'c mut Replies,
    ) -> Self {
        Self {
            connection,
            replies,
        }
    }

    /// Does what `steps` say. Where one fails that a handler is for, what they
    /// did is undone, and the handler does what it says.
    pub(super) fn all<'d>(&'d mut self, steps: &'d Steps) -> Done<'d> {
        Box::pin(async move {
            if steps.handlers().is_empty() {
                return self.each(steps.steps()).await;
            }
            self.connection.block.enter();
            let Err(refusal) = self.each(steps.steps()).await else {
                self.connection.block.leave();
                self.joined();
                return Ok(());
            };
            let mut handlers = steps.handlers().iter();
            let Some(handler) = handlers.find(|handler| handler.is_for(refusal.code())) else {
                return Err(refusal);
            };
            let saves = self.connection.block.saves();
            self.connection.block.undo();
            self.connection.settings.turn(Turned::Back(saves));
            self.joined();
            self.each(handler.steps()).await
        })
    }

    /// What was set since the last savepoint is so for what there was before it.
    fn joined(&mut self) {
        let saves = self.connection.block.saves();
        self.connection.settings.turn(Turned::Joined(saves));
    }

    fn each<'d>(&'d mut self, steps: &'d [Step]) -> Done<'d> {
        Box::pin(async move {
            for step in steps {
                self.one(step).await?;
            }
            Ok(())
        })
    }

    async fn one(&mut self, step: &Step) -> Result<(), Refusal> {
        match step {
            Step::Run(statement) => self.run(statement).await,
            Step::Execute(query) => {
                let Value::Text(text) = self.value(query).await? else {
                    let said = "query string argument of EXECUTE is null";
                    return Err(Refusal::new(State::NoValue, said));
                };
                let room = self.connection.block.room();
                for statement in Statements::of(&text, &room)? {
                    self.run(statement.text()).await?;
                }
                Ok(())
            }
            Step::If { arms, otherwise } => self.first(arms, otherwise).await,
            Step::Block(steps) => self.all(steps).await,
            Step::Raise(level, message) => {
                let said = self.value(message).await?.to_string();
                self.raise(*level, said)
            }
            _ => Err(unsupported()),
        }
    }

    /// Does the steps of the first of `arms` whose condition holds, or what is
    /// to be done `otherwise`.
    async fn first(
        &mut self,
        arms: &[(String, Vec<Step>)],
        otherwise: &[Step],
    ) -> Result<(), Refusal> {
        for (condition, steps) in arms {
            if self.holds(condition).await? {
                return self.each(steps).await;
            }
        }
        self.each(otherwise).await
    }

    /// Says `said`, or fails with it.
    fn raise(&mut self, level: Level, said: String) -> Result<(), Refusal> {
        let note = match level {
            Level::Exception => return Err(Refusal::new(State::Raised, said)),
            Level::Warning => Refusal::warning(State::Warned, said),
            Level::Notice => Refusal::notice(said),
            Level::Info => Refusal::info(said),
            // Clients hear these only once they ask for them, which they cannot.
            Level::Log | Level::Debug | _ => return Ok(()),
        };
        self.replies.noted(&note);
        Ok(())
    }

    /// Whether `condition`, a query, comes to what is true.
    async fn holds(&mut self, condition: &str) -> Result<bool, Refusal> {
        let value = self.value(condition).await?;
        if value == Value::Null {
            return Ok(false);
        }
        if let Value::Bool(holds) = value {
            return Ok(holds);
        }
        let said = "the condition of IF is neither true nor false";
        Err(Refusal::new(State::Mistyped, said))
    }

    /// The one value that `query` comes to.
    async fn value(&mut self, query: &str) -> Result<Value, Refusal> {
        let row = apart(|| self.connection.row(query, Company::Others, self.replies)).await?;
        Ok(row.into_iter().next().unwrap_or(Value::Null))
    }

    /// Does what `statement` says. Its rows go nowhere.
    async fn run(&mut self, statement: &str) -> Result<(), Refusal> {
        let prepared = self.connection.prepare(statement, &[]).await?;
        match prepared.asked(&BTreeMap::new()) {
            Some(Asked::Data(..)) => {}
            Some(Asked::Session(session)) if is_within(session) => {}
            _ => return Err(unsupported()),
        }
        let values = prepared.read(Giver::Nobody, (&[], &Formats::TEXT), None)?;
        let with = (Formats::TEXT, self.connection.load.another());
        let mut portal = Portal::new(Arc::new(prepared), values, with)?;
        apart(|| {
            self.connection
                .run(&mut portal, Company::Others, self.replies)
        })
        .await
    }
}

/// Whether `DO` may do as `session` says, which leaves the transaction and
/// what the connection keeps as they are.
const fn is_within(session: &Session) -> bool {
    matches!(
        session,
        Session::Set { .. }
            | Session::Reset(_)
            | Session::Lock { .. }
            | Session::Own { .. }
            | Session::Constraints { .. }
            | Session::Tend {
                kind: Tending::Analyze | Tending::Reindex,
                ..
            }
            | Session::Notify { .. }
            | Session::Listen(_)
            | Session::Unlisten(_)
            | Session::Extend(_)
    )
}

fn unsupported() -> Refusal {
    Refusal::new(State::Unsupported, "DO does not run it yet")
}
