//! How a replica answers what is read as of a moment.

pub(in crate::remote) mod history;
mod part;
mod query;
mod rows;
mod sweep;
mod walk;

use std::error::Error;
use std::mem::take;
use std::slice;
use std::sync::{Arc, LazyLock};

use oleaph_consensus::Replicated;
use oleaph_gql::{Posed, Room, Stage};
use oleaph_graph::Found;
use oleaph_shard::{Reading, SpaceId};
use oleaph_shares::{Portion, Store};
use oleaph_storage::{Abort, Deadline, Failure, Keys, Quota, Unsettled, Witness};
use oleaph_turns::Whose;
use oleaph_watches::Recorder;

use self::part::{Part, Unread};
use self::query::Begun;
use self::rows::Rows;
use self::walk::Walking;
use crate::remote::{AsOf, Look, Reply, Sight, failed};

/// How many steps rows take and how many rows are made of them, both
/// counted together, while the shard does nothing else: about a
/// millisecond's worth, as [`MOST_LATEST`](crate::remote::MOST_LATEST) reads
/// are. Of a walk, how many vertices it goes on from, and edges it takes.
const MOST_AT_ONCE: usize = 1 << 10;

/// How often the shard goes on with the rows or the walk of one look.
const TURNS: u32 = 16;

/// The most bytes that the queries take which the members in this process answer for
/// those who asked them, all together. What finds no room is left to whoever asked, who
/// has room of their own for it or not.
const MOST_TAKEN: usize = 536_870_912;

/// What they take, by the space that they are asked of.
static TAKEN: LazyLock<Store<SpaceId>> = LazyLock::new(|| Store::of(MOST_TAKEN));

/// The memory for what is asked of `space` in one call.
fn room(space: SpaceId) -> Room {
    Room::sharing(TAKEN.load(space, Portion::Same))
}

/// Why a [`Look`] finds nothing in a shard.
#[derive(Debug)]
enum Blind<E> {
    /// The shard does not hold all it reads.
    Elsewhere,
    /// The shard cannot tell as of the moment.
    Unsettled(Unsettled),
    /// It is no look at all.
    Unfit(String),
    /// What it asks for comes to so many bytes by now, more than it has room for.
    TooMuch(u64),
    /// The medium failed.
    Medium(E),
}

impl<E: Error> From<Unread<E>> for Blind<E> {
    fn from(unread: Unread<E>) -> Self {
        match unread {
            Unread::Unsettled(unsettled) => Self::Unsettled(unsettled),
            Unread::Medium(error) => Self::Medium(error),
            Unread::Unlike | Unread::TooMuch => Self::Unfit(unread.to_string()),
        }
    }
}

/// What a shard goes on with, some at a time.
#[derive(Debug)]
enum Way<'a> {
    Rows(Box<Rows>),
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

/// How far the looks of one call came.
enum Seen {
    /// To the end: this is all that is seen.
    All(Vec<Sight>),
    /// Others may need a turn before the rest.
    Some,
    /// To a query that takes longer than the others are to wait for.
    Long(Arc<Posed>),
}

/// What the looks of one call find in a shard, some at a time.
#[derive(Debug)]
struct Sights<'a> {
    ahead: slice::Iter<'a, Look>,
    /// What has not gone as far as it may.
    way: Option<Way<'a>>,
    seen: Vec<Sight>,
    /// What values may come to between them, and what they did so far.
    quota: Quota,
    bytes: u64,
    /// The memory for each of them.
    room: Room,
}

impl<'a> Sights<'a> {
    fn new(asked: &'a AsOf, room: Room) -> Self {
        Self {
            ahead: asked.looks().iter(),
            way: None,
            seen: Vec::new(),
            quota: asked.quota(),
            bytes: 0,
            room,
        }
    }

    /// Notes that the look it was at sees this.
    fn see(&mut self, sight: Sight) {
        self.seen.push(sight);
    }

    /// Counts the value that `sight` is, if it is one.
    fn count<E>(&mut self, sight: &Sight) -> Result<(), Blind<E>> {
        if let Sight::Value(value) = sight {
            let bytes = Quota::weigh(value.as_ref().map_or(0, Vec::len));
            self.bytes = self.bytes.saturating_add(bytes);
            if self.bytes > self.quota.bytes() {
                return Err(Blind::TooMuch(self.bytes));
            }
        }
        Ok(())
    }

    /// Looks on in `part`.
    fn go<M: Keys>(&mut self, part: &Part<'_, M>) -> Result<Seen, Blind<M::Error>> {
        loop {
            match self.way.as_mut().map(|way| way.go(part)).transpose()? {
                Some(Stage::Paused) => return Ok(Seen::Some),
                Some(Stage::Over) | None => {}
            }
            if let Some(way) = self.way.take() {
                self.seen.push(way.finish()?);
            }
            self.seen.extend(vertices(&mut self.ahead, part)?);
            match self.ahead.next() {
                Some(Look::Rows(fragment)) => {
                    self.way = Some(Way::Rows(Box::new(Rows::begin(
                        part,
                        fragment,
                        self.room.another(),
                    )?)));
                }
                Some(Look::Walk(walk)) => self.way = Some(Way::Walk(Walking::begin(part, walk)?)),
                Some(Look::Query(question)) => {
                    match query::begin(part, question, self.room.another())? {
                        Begun::Answered(sight) => self.seen.push(sight),
                        Begun::Long(posed) => return Ok(Seen::Long(posed)),
                    }
                }
                Some(look) => {
                    let sight = see(look, part)?;
                    self.count(&sight)?;
                    self.seen.push(sight);
                }
                None => return Ok(Seen::All(take(&mut self.seen))),
            }
        }
    }
}

/// What the looks at a vertex that `ahead` begins with find in `part`, all of
/// them at once, as a client names the many that it reads together.
fn vertices<M: Keys>(
    ahead: &mut slice::Iter<'_, Look>,
    part: &Part<'_, M>,
) -> Result<Vec<Sight>, Blind<M::Error>> {
    let looks = ahead.as_slice().iter();
    let reads = looks.map_while(|look| {
        if let Look::Vertex(read) = look {
            part.holds(read.vgp()).then_some(*read)
        } else {
            None
        }
    });
    let reads: Vec<_> = reads.collect();
    if reads.is_empty() {
        return Ok(Vec::new());
    }
    *ahead = ahead
        .as_slice()
        .get(reads.len()..)
        .unwrap_or_default()
        .iter();
    let found = part.vertex_each(&reads)?.into_iter();
    Ok(found.map(Sight::Vertex).collect())
}

/// What `look`, for no rows, no walk and no vertex held here, finds in
/// `part`, or why nothing.
fn see<M: Keys>(look: &Look, part: &Part<'_, M>) -> Result<Sight, Blind<M::Error>> {
    match look {
        Look::Vertices(roster) if part.holds_all(&roster.partitions()) => {
            Ok(Sight::Vertices(part.list(roster)?))
        }
        Look::Tied(roster) if part.holds_all(&roster.partitions()) => {
            Ok(Sight::Vertices(part.tied(roster)?))
        }
        Look::Count(roster) if part.holds_all(&roster.partitions()) => {
            Ok(Sight::Count(part.count_listed(roster)?))
        }
        Look::Value(key) if part.holds_key(key) => Ok(Sight::Value(part.value(key)?)),
        Look::Lifetime(key) if part.holds_key(key) => Ok(Sight::Lifetime(part.lifetime(key)?)),
        Look::Start(key) if part.holds_key(key) => Ok(Sight::Start {
            shard: part.shard().clone(),
            at: part.version()?,
        }),
        Look::Sweep(window) => {
            let swept = part.sweep(window)?.ok_or(Blind::Elsewhere)?;
            Ok(Sight::Swept(swept))
        }
        Look::Common(common) => Ok(Sight::Vertex(
            walk::common(part, common)?.map(Found::Neighbors),
        )),
        Look::Mind(mind) => part.mind(mind)?.map(Sight::Minded).ok_or(Blind::Elsewhere),
        Look::Vertex(_)
        | Look::Vertices(_)
        | Look::Count(_)
        | Look::Tied(_)
        | Look::Value(_)
        | Look::Lifetime(_)
        | Look::Rows(_)
        | Look::Start(_)
        | Look::Walk(_)
        | Look::Query(_) => Err(Blind::Elsewhere),
    }
}

/// The answer to `asked` of `replica`, which leads its shard or is of its
/// committee: when only the shard's clock is short of the moment, it pledges
/// that nothing more commits by then ([`Replicated::pledge`]) and reads
/// again, so an idle shard is read in one call too.
///
/// What it looks at `recorder` notes, if there is one.
pub(super) async fn lead(
    replica: &impl Replicated,
    asked: &AsOf,
    recorder: Option<&Arc<Recorder>>,
) -> Reply {
    let reply = answer(replica, asked, (Deadline::ZERO, recorder)).await;
    if !matches!(reply, Reply::Unsettled(Unsettled::Open { .. })) {
        return reply;
    }
    match replica.pledge(asked.moment()).await {
        Ok(pledged) => answer(replica, asked, (pledged, recorder)).await,
        Err(error) => failed(error),
    }
}

/// The answer to `asked` of `replica` as its state stands, which pledged
/// that nothing more commits by `pledged`.
///
/// What it finds is of one moment, however often others have a turn in
/// between.
async fn answer<R: Replicated>(
    replica: &R,
    asked: &AsOf,
    (pledged, recorder): (Deadline, Option<&Arc<Recorder>>),
) -> Reply {
    let moment = asked.moment();
    let mut sights = Sights::new(asked, room(replica.shard().space()));
    loop {
        let turn = replica.read(|state| {
            let state = noted(state.pledged(pledged), recorder);
            told(state, moment, sights.go(&Part::new(state, moment)))
        });
        let posed = match turn.await.map_err(failed).and_then(settled) {
            Ok(Seen::Some) => continue,
            Ok(Seen::All(all)) => return Reply::AsOf(all),
            Ok(Seen::Long(posed)) => posed,
            Err(reply) => return reply,
        };
        let recorder = recorder.cloned();
        let whose = Whose::of((replica.shard().space(), "queries"));
        let apart = replica.read_apart(whose, move |state| {
            let state = noted(state.pledged(pledged), recorder.as_ref());
            told(
                state,
                moment,
                query::long(&Part::new(state, moment), &posed),
            )
        });
        match apart.await.map_err(failed).and_then(settled) {
            Ok(sight) => sights.see(sight),
            Err(reply) => return reply,
        }
    }
}

/// `state`, what is read of which `recorder` notes, if there is one.
pub(super) fn noted<'s, M>(
    state: Reading<'s, M>,
    recorder: Option<&'s Arc<Recorder>>,
) -> Reading<'s, M> {
    let witness = recorder.map(|recorder| -> &dyn Witness { recorder.as_ref() });
    state.witnessed(witness)
}

/// What was seen in a turn, or the reply when there is nothing to see; the
/// outer error is the medium's.
type Turn<T, E> = Result<Result<T, Reply>, E>;

/// As [`Turn`] says, with a reply for the medium's error too.
fn settled<T, E: Error + Send + Sync + 'static>(turn: Turn<T, E>) -> Result<T, Reply> {
    turn.unwrap_or_else(|error| {
        let error = oleaph_consensus::Error::Failed(Box::new(error));
        Err(failed(error))
    })
}

/// What was `seen` in `state` as of `moment`, or the reply that says why
/// nothing was.
fn told<M: Keys, T>(
    state: Reading<'_, M>,
    moment: Deadline,
    seen: Result<T, Blind<M::Error>>,
) -> Turn<T, M::Error> {
    let blind = match seen {
        Ok(seen) => return Ok(Ok(seen)),
        Err(blind) => blind,
    };
    Ok(Err(match blind {
        Blind::Elsewhere => Reply::Misrouted(state.shard().clone()),
        Blind::Unsettled(unsettled) => waiting(state, moment, unsettled),
        Blind::Unfit(why) => Reply::Failed(why),
        Blind::TooMuch(bytes) => Reply::Refused(Abort::Failed(Failure::TooMuch(bytes))),
        Blind::Medium(error) => return Err(error),
    }))
}

/// Why `state`, which is `unsettled`, cannot tell what was as of `moment`.
pub(super) fn waiting<M: Keys>(
    state: Reading<'_, M>,
    moment: Deadline,
    unsettled: Unsettled,
) -> Reply {
    self::unsettled(unsettled, state.kv().held_before(moment))
}

/// The answer to what was asked as of a moment that a shard cannot tell of
/// yet, or no more, which is `why`. `held` is the transaction that it is to
/// have decided before it can, if there is one.
#[must_use]
pub fn unsettled(why: Unsettled, held: Option<Abort>) -> Reply {
    let held = held.filter(|_| matches!(why, Unsettled::Open { .. }));
    held.map_or(Reply::Unsettled(why), Reply::Refused)
}

#[cfg(test)]
mod tests {
    use oleaph_shard::SpaceId;

    use super::room;

    //= docs/protection.md#memory-for-requests
    //# What a node
    //# works out for the queries of other nodes has 512 MiB of its own, and one space takes at most half
    //# of it.
    #[test]
    fn one_space_takes_half_of_what_there_is_for_all_of_them() {
        let [one, other] = [1, 2].map(|space| room(SpaceId::new(space)));
        let mebibytes = |many: usize| many << 20;
        assert!(one.take(mebibytes(257)).is_err());
        let held = one.take(mebibytes(250));
        assert!(held.is_ok());
        // Half of what the first left.
        assert!(other.take(mebibytes(132)).is_err());
        assert!(other.take(mebibytes(125)).is_ok());
        drop(held);
        assert!(other.take(mebibytes(250)).is_ok());
    }
}
