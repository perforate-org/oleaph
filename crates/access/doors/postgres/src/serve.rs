//! The server: it takes clients over TCP and answers each on its own task.
//!
//! A client may send many messages before it reads a reply. They are done
//! once it waits, as it says itself, and all that is said of them goes out
//! together: a statement and the values of its parameters are one trip
//! between the client and here.

use std::convert::Infallible;
use std::future::pending;
use std::io;
use std::net::IpAddr;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use oleaph_client::Shards;
use oleaph_doors::senders::{Act, Senders};
use oleaph_doors::{Amid, Door, Ends, Load, Network};
use oleaph_query::Known;
use oleaph_shard::SpaceId;
use tokio::net::TcpListener;

use crate::cancel::{Leaving, Running};
use crate::connection::{After, Channels, Connection};
use crate::frame::{First, Key};
use crate::guard::{Guard, no_database};
use crate::line::{Broken, Came, Duplex, Line};
use crate::privacy::Privacy;
use crate::refusal::{Refusal, State};
use crate::reply::Replies;
use crate::startup::Startup;

/// How long a client has to begin and show who it is, as in `PostgreSQL`:
/// those who are not let in yet would take the room of others.
const PATIENCE: Duration = Duration::from_secs(60);

/// The spaces that a server's clients reach, each a database to them.
pub trait Databases: Send + Sync + 'static {
    /// What holds them.
    type Shards: Shards + Send + 'static;

    /// The shards that hold them.
    fn shards(&self) -> &Self::Shards;

    /// The catalogs that their queries have read.
    fn known(&self) -> &Arc<Known>;

    /// The channels that their clients listen on.
    fn channels(&self) -> &Arc<Channels>;

    /// The space that is called `name`, if there is one.
    fn space(&self, name: &str) -> impl Future<Output = Option<SpaceId>> + Send;
}

/// Answers each client that connects to `listener` and that `guard` lets in
/// with what `databases` hold, until the task that runs it is dropped.
pub async fn serve<D: Databases>(listener: TcpListener, databases: Arc<D>, guard: Guard) {
    let running = Arc::default();
    let guard = Arc::new(guard);
    let door = Door::new(listener);
    loop {
        let stream = door.next().await;
        let databases = Arc::clone(&databases);
        let running = Arc::clone(&running);
        let guard = Arc::clone(&guard);
        drop(tokio::spawn(async move {
            let privacy = if stream.is_local() {
                Privacy::Private
            } else {
                Privacy::Open
            };
            let ends = stream.ends();
            let meets = Meets {
                network: stream.network(),
                load: Load::from(stream.network()),
                amid: stream.amid(),
                databases: &*databases,
                guard: &guard,
                running: &running,
                from: stream.origin(),
            };
            // A client that goes away is no fault of the server's.
            let begun = tokio::time::timeout(PATIENCE, meets.begin(stream, (privacy, ends))).await;
            if let Ok(Ok(Some((line, connection)))) = begun {
                let _gone = serve_one(line, connection).await;
            }
        }));
    }
}

/// What a client meets that connects.
#[derive(Debug)]
struct Meets<'a, D> {
    /// Where the client comes from.
    network: Option<Network>,
    /// Counts what it sends and has kept.
    load: Load,
    /// What is told when it is in the middle of a message.
    amid: Amid,
    databases: &'a D,
    guard: &'a Guard,
    running: &'a Arc<Running>,
    /// The address it comes from.
    from: IpAddr,
}

impl<'a, D: Databases> Meets<'a, D> {
    /// The connection of the client on `stream`, of such `privacy` and with
    /// these `ends`, once it
    /// has begun; `None` when it is over by then.
    async fn begin(
        &self,
        stream: impl Duplex + 'static,
        (mut privacy, ends): (Privacy, Option<Ends>),
    ) -> io::Result<Option<(Line, Connection<'a, D::Shards>)>> {
        let mut line = Line::new(stream, (self.load.another(), self.amid.clone()));
        let mut replies = Replies::default();
        let mut tls = self.guard.tls();
        let (minor, mut startup) = loop {
            if let Some(certified) = tls
                && line.is_encrypting().await?
            {
                line = line.encrypting(certified).await?;
                (tls, privacy) = (None, Privacy::Private);
            }
            match (line.first().await?, tls) {
                (None, _) => return Ok(None),
                (Some(Ok(First::Encrypt)), Some(certified)) => {
                    line = line.encrypted(certified).await?;
                    (tls, privacy) = (None, Privacy::Private);
                }
                (Some(Ok(First::Encrypt | First::Kerberos)), _) => line.stay_plain().await?,
                (Some(Ok(First::Cancel(key))), _) => {
                    self.running.stop(key);
                    return Ok(None);
                }
                (Some(Ok(First::Start { minor, settings })), _) => {
                    break (minor, Startup::of(settings));
                }
                (Some(Err(broken)), _) => {
                    let said = "version 3 of the protocol is spoken here";
                    return turned_away(line, told(broken, said)).await;
                }
            }
        };
        startup.ends = ends;
        if minor > 0 || !startup.unknown.is_empty() {
            replies.negotiate(0, &startup.unknown);
            line.send(&mut replies).await?;
        }
        let shards = self.databases.shards();
        let met = (&mut line, privacy);
        let rights = match self.guard.admit(met, &startup, shards.now()).await? {
            None => return Ok(None),
            Some(Err(turned)) => {
                let (refusal, why) = turned.told();
                if refusal.is_of_pass() {
                    Senders::here().count(self.network, Act::Failure);
                }
                let state = refusal.state();
                let left = turned_away(line, refusal).await;
                self.note(&startup, (state, why)).await;
                return left;
            }
            Some(Ok(rights)) => rights,
        };
        let Some(space) = self.databases.space(&startup.database).await else {
            return turned_away(line, no_database(&startup)).await;
        };
        let known = Arc::clone(self.databases.known());
        let asked = (shards, known, Arc::clone(self.databases.channels()));
        let entry = self.running.enter(Key {
            process: process(getrandom::u32().map_err(io::Error::other)?),
            secret: getrandom::u32().map_err(io::Error::other)?,
        });
        let mut connection =
            Connection::new(asked, (space, &startup, rights), entry).counted_by(&line.load());
        connection.welcome(startup.set, &mut replies);
        line.send(&mut replies).await?;
        Ok(Some((line, connection)))
    }

    /// Has those who look after the database that a client began with, as
    /// `startup` says, know `why` it was not let in. It comes after the answer,
    /// which so takes no longer where there is such a database.
    async fn note(&self, startup: &Startup, why: (State, &'static str)) {
        if let Some(space) = self.databases.space(&startup.database).await {
            self.databases.known().turned_away(space, self.from, why);
        }
    }
}

/// Tells the client on `line` why it is not let in, and leaves it.
async fn turned_away<T>(mut line: Line, why: Refusal) -> io::Result<Option<T>> {
    let mut replies = Replies::default();
    replies.refused(&why.fatal());
    line.send(&mut replies).await?;
    Ok(None)
}

/// Why nothing more of a client is read that is `broken`, or that sent what is
/// no message, as is `said`.
fn told(broken: Broken, said: &str) -> Refusal {
    match broken {
        Broken::Malformed => Refusal::new(State::Protocol, said),
        Broken::Crowded => Refusal::crowded("what the client sends"),
    }
}

/// Answers the client on `line` of `connection` until it leaves, and what it
/// holds is given back then.
async fn serve_one<S: Shards>(line: Line, mut connection: Connection<'_, S>) -> io::Result<()> {
    let staying = connection.keep();
    let answering = async {
        let answered = answer(line, &mut connection).await;
        connection.leave().await;
        answered
    };
    let last = tokio::select! {
        answered = answering => answered?,
        never = staying => match never {},
    };
    // It may take a while to read them, and nothing is kept for it any more.
    drop(connection);
    last.finish().await
}

/// Answers the client on `line` of `connection` until it leaves: what is left
/// to tell it.
async fn answer<S: Shards>(line: Line, connection: &mut Connection<'_, S>) -> io::Result<Replies> {
    let (mut line, mut replies) = line.parted();
    loop {
        let came = {
            let mut coming = pin!(line.messages());
            let mut tires = Box::pin(connection.tires());
            loop {
                tokio::select! {
                    came = &mut coming => break came?,
                    heard = connection.hear() => {
                        replies.told(&heard);
                        if let Err(lost) = connection.check() {
                            replies.refused(&lost);
                            return Ok(replies);
                        }
                    }
                    why = &mut tires => {
                        // What it waits for is of a type too deep for this one.
                        let told: BoxFuture<'_, After> = Box::pin(connection.tire(why, &mut replies));
                        if told.await == After::Close {
                            return Ok(replies);
                        }
                        tires = Box::pin(connection.tires());
                    }
                }
                replies.send().await?;
            }
        };
        let Came { messages, broken } = came;
        if let Err(lost) = connection.check() {
            replies.refused(&lost);
            return Ok(replies);
        }
        let leaving = connection.leaving();
        let after = tokio::select! {
            biased;
            after = connection.heed(messages, &mut replies) => after,
            never = gone(&mut line, leaving) => match never {},
        };
        match (after, broken) {
            (After::Open, None) => replies.send().await?,
            (After::Open, Some(broken)) => {
                replies.refused(&told(broken, "the message is malformed").fatal());
                return Ok(replies);
            }
            (After::Close, _) => return Ok(replies),
        }
    }
}

/// Has `leaving` told once the client on `line` left.
async fn gone(line: &mut Line, leaving: Leaving) -> Infallible {
    line.left().await;
    leaving.tell();
    pending().await
}

/// The number of a connection, of `random`. Clients take it for one with a sign, and
/// `PostgreSQL` has none below zero.
const fn process(random: u32) -> u32 {
    random >> 1
}

#[cfg(test)]
mod tests;
