//! How a replica answers what is read as of a moment.

mod part;
mod rows;
mod walk;

use std::error::Error;
use std::mem::take;
use std::slice;
use std::task::Poll;

use oleaph_consensus::Replicated;
use oleaph_gql::Stage;
use oleaph_graph::Found;
use oleaph_shard::Reading;
use oleaph_storage::{Command, Deadline, Keys, Unsettled};

use self::part::{Part, Unread};
use self::rows::Rows;
use self::walk::Walking;
use crate::remote::{AsOf, Look, Reply, Sight, failed};

/// The most times a leader moves its shard's clock on for one call: more
/// than a moment, a microsecond, takes to pass.
const MOST_TICKS: usize = 32;

/// How many steps rows take and how many rows are made of them, both
/// counted together, while the shard does nothing else: about a
/// millisecond's worth, as [`MOST_LATEST`](crate::remote::MOST_LATEST) reads
/// are. Of a walk, how many vertices it goes on from, and edges it takes.
const MOST_AT_ONCE: usize = 1 << 10;

/// How often the shard goes on with the rows or the walk of one look.
const TURNS: u32 = 16;

/// Why a [`Look`] finds nothing in a shard.
#[derive(Debug)]
enum Blind<E> {
    /// The shard does not hold all it reads.
    Elsewhere,
    /// The shard cannot tell as of the moment.
    Unsettled(Unsettled),
    /// It is no look at all.
    Unfit(String),
    /// The medium failed.
    Medium(E),
}

impl<E: Error> From<Unread<E>> for Blind<E> {
    fn from(unread: Unread<E>) -> Self {
        match unread {
            Unread::Unsettled(unsettled) => Self::Unsettled(unsettled),
            Unread::Unlike => Self::Unfit(unread.to_string()),
            Unread::Medium(error) => Self::Medium(error),
        }
    }
}

/// What a shard goes on with, some at a time.
#[derive(Debug)]
enum Way<'a> {
    Rows(Rows),
    Walk(Walking<'a>),
}

impl Way<'_> {
    /// Takes it on in `part`, for a turn.
    fn go<M: Keys>(&mut self, part: &Part<'_, M>) -> Result<Stage, Blind<M::Error>> {
        match self {
            Self::Rows(rows) => rows.go(part),
            Self::Walk(walking) => Ok(walking.go(part)?),
        }
    }

    /// Where it came to.
    fn finish<E>(self) -> Result<Sight, Blind<E>> {
        match self {
            Self::Rows(rows) => rows.finish().map(Sight::Rows),
            Self::Walk(walking) => Ok(Sight::Walked(walking.finish())),
        }
    }
}

/// What the looks of one call find in a shard, some at a time.
#[derive(Debug)]
struct Sights<'a> {
    ahead: slice::Iter<'a, Look>,
    /// What has not gone as far as it may.
    way: Option<Way<'a>>,
    seen: Vec<Sight>,
}

impl<'a> Sights<'a> {
    fn new(looks: &'a [Look]) -> Self {
        Self {
            ahead: looks.iter(),
            way: None,
            seen: Vec::new(),
        }
    }

    /// Looks on in `part`: all that is seen, once others need have no turn
    /// before the rest is.
    fn go<M: Keys>(&mut self, part: &Part<'_, M>) -> Result<Poll<Vec<Sight>>, Blind<M::Error>> {
        loop {
            match self.way.as_mut().map(|way| way.go(part)).transpose()? {
                Some(Stage::Paused) => return Ok(Poll::Pending),
                Some(Stage::Over) | None => {}
            }
            if let Some(way) = self.way.take() {
                self.seen.push(way.finish()?);
            }
            match self.ahead.next() {
                Some(Look::Rows(fragment)) => {
                    self.way = Some(Way::Rows(Rows::begin(part, fragment)?));
                }
                Some(Look::Walk(walk)) => self.way = Some(Way::Walk(Walking::begin(part, walk)?)),
                Some(look) => self.seen.push(see(look, part)?),
                None => return Ok(Poll::Ready(take(&mut self.seen))),
            }
        }
    }
}

/// What `look`, for no rows and no walk, finds in `part`, or why nothing.
fn see<M: Keys>(look: &Look, part: &Part<'_, M>) -> Result<Sight, Blind<M::Error>> {
    match look {
        Look::Vertex(read) if part.holds(read.vgp()) => Ok(Sight::Vertex(part.vertex(read)?)),
        Look::Vertices(roster) if part.holds_all(&roster.partitions()) => {
            Ok(Sight::Vertices(part.list(roster)?))
        }
        Look::Value(key) if part.holds_key(key) => Ok(Sight::Value(part.value(key)?)),
        Look::Start(vgp) if part.holds(*vgp) => Ok(Sight::Start {
            shard: part.shard().clone(),
            at: part.version()?,
        }),
        Look::Common(common) => Ok(Sight::Vertex(
            walk::common(part, common)?.map(Found::Neighbors),
        )),
        Look::Vertex(_)
        | Look::Vertices(_)
        | Look::Value(_)
        | Look::Rows(_)
        | Look::Start(_)
        | Look::Walk(_) => Err(Blind::Elsewhere),
    }
}

/// The answer to `asked` of `replica`, which leads its shard: when only
/// the shard's clock is short of the moment, it pledges that nothing more
/// commits by then ([`Replicated::pledge`]) and reads again. A replica that
/// makes no such pledge moves the clock on with a [`Command::Tick`] instead,
/// so an idle shard is read in one call either way.
/// A moment that is the clock's own closes once the next one begins, sooner
/// than the caller would ask again: it ticks until then.
pub(super) async fn lead(replica: &impl Replicated, asked: &AsOf) -> Reply {
    let mut reply = answer(replica, asked).await;
    if !matches!(reply, Reply::Unsettled(Unsettled::Open { .. })) {
        return reply;
    }
    match replica.pledge(asked.moment()).await {
        Ok(pledged) if pledged >= asked.moment() => {
            return answer_by(replica, asked, pledged).await;
        }
        Ok(_) => {}
        Err(error) => return failed(error),
    }
    for _ in 0..MOST_TICKS {
        if let Err(error) = replica.propose(Command::Tick).await {
            return failed(error);
        }
        reply = answer(replica, asked).await;
        if !is_next(asked.moment(), &reply) {
            break;
        }
    }
    reply
}

/// Whether `reply` says that `moment` is the next to close.
fn is_next(moment: Deadline, reply: &Reply) -> bool {
    matches!(reply, Reply::Unsettled(Unsettled::Open { closed }) if closed.next() == moment)
}

/// The answer to `asked` of `replica` as its state stands.
///
/// What it finds is of one moment, however often others have a turn in
/// between.
pub(crate) async fn answer<R: Replicated>(replica: &R, asked: &AsOf) -> Reply {
    answer_by(replica, asked, Deadline::new(0)).await
}

/// As [`answer`], of a replica that pledged that nothing more commits by
/// `pledged`.
async fn answer_by<R: Replicated>(replica: &R, asked: &AsOf, pledged: Deadline) -> Reply {
    let mut sights = Sights::new(asked.looks());
    loop {
        let turn = replica.read(|state| turn(state.pledged(pledged), asked.moment(), &mut sights));
        match turn.await {
            Ok(Ok(Poll::Pending)) => {}
            Ok(Ok(Poll::Ready(reply))) => return reply,
            Ok(Err(error)) => return failed(oleaph_consensus::Error::Failed(Box::new(error))),
            Err(error) => return failed(error),
        }
    }
}

/// Has `sights` look on in `state` as of `moment`: the reply, once there is
/// one. The error is the medium's.
fn turn<M: Keys>(
    state: Reading<'_, M>,
    moment: Deadline,
    sights: &mut Sights<'_>,
) -> Result<Poll<Reply>, M::Error> {
    let blind = match sights.go(&Part::new(state, moment)) {
        Ok(seen) => return Ok(seen.map(Reply::AsOf)),
        Err(blind) => blind,
    };
    Ok(Poll::Ready(match blind {
        Blind::Elsewhere => Reply::Misrouted(state.shard().clone()),
        Blind::Unsettled(Unsettled::Open { closed }) => state
            .kv()
            .held_before(moment)
            .map_or(Reply::Unsettled(Unsettled::Open { closed }), Reply::Refused),
        Blind::Unsettled(unsettled) => Reply::Unsettled(unsettled),
        Blind::Unfit(why) => Reply::Failed(why),
        Blind::Medium(error) => return Err(error),
    }))
}
