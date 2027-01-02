//! What a client believes of a Byzantine fault tolerant shard: only what
//! enough of its committee say alike.
//!
//! A committee of `n` members tolerates `f = (n - 1) / 3` that lie. A
//! reply that `f + 1` members give alike comes from at least one honest
//! member, so it is what the decided state holds. A start of a
//! transaction asks more: `2f + 1` members name the shard alike, and the
//! version taken is the `f + 1`-th highest they name. At least one honest
//! member applied that version, so it is decided; and at least one honest
//! member names that version or a lower one, so it is no older than the
//! honest members' own.
//!
//! An honest member may be behind, though, and with one that lies make
//! `f + 1` that name an old state. So no reply is of a state older than
//! the newest this client saw, its floor: a member that reads an older one
//! says nothing, and a transaction begins at the floor at the earliest,
//! which is decided, as the client saw it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::pin::pin;

use futures_util::StreamExt as _;
use futures_util::future::{Either, join_all, select};
use futures_util::stream::{self, FuturesUnordered};
use oleaph_consensus::{NodeId, Peer, Tolerance};
use oleaph_feed::{Changes, Entry, History};
use oleaph_shard::{Shard, ShardId};
use oleaph_storage::{Abort, Deadline, Digest, Unreadable, Version};

use super::Time;
use crate::remote::{Call, Reply, Request, Takes, Told};
use crate::shards::reach::Missed;
use crate::shards::voices::{Attended, Voice};
use crate::signed::STATUS_PAUSE;
use crate::signed::easing::{Easing, SHORT};

/// Which chance a read of a committee has: the first, or, once another
/// committee took over, the last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Chance {
    First,
    Last,
}

/// The replies of a committee's members to one call, until enough agree.
#[derive(Debug)]
pub(crate) struct Tally {
    /// How many members may lie, and so how many must agree.
    tolerance: Tolerance,
    /// The newest version of the shard this client saw.
    floor: Version,
    /// Each reply given, with how many members gave it.
    alike: Vec<(Reply, usize)>,
    /// Each shard that members began on, with the versions they named.
    begun: Vec<(Shard, Vec<Version>)>,
    /// What members told of what the shard changed.
    traced: Traced,
}

impl Tally {
    /// A tally of the replies of a committee of `members`, or `None` when
    /// there are none to agree.
    pub(crate) fn new(members: usize) -> Option<Self> {
        Some(Self {
            tolerance: Tolerance::of(members)?,
            floor: Version::ZERO,
            alike: Vec::new(),
            begun: Vec::new(),
            traced: Traced::default(),
        })
    }

    /// The same tally, for a client that saw the shard at `floor`.
    pub(crate) const fn above(mut self, floor: Version) -> Self {
        self.floor = floor;
        self
    }

    /// How many members to ask at first: as many as must agree.
    pub(crate) const fn wanted(&self, call: &Call) -> usize {
        if matches!(call, Call::Begin | Call::History(_)) {
            self.strong()
        } else {
            self.weak()
        }
    }

    /// Counts `reply` from one more member: the reply the committee
    /// agrees on, once it does.
    ///
    /// A member that is behind the version read or the floor, does not lead, or holds
    /// no replica says nothing of the decided state, and is not counted.
    pub(crate) fn add(&mut self, reply: Reply) -> Option<Reply> {
        match reply {
            Reply::Begun { shard, at } => self.begin(shard, at),
            Reply::History(history) => {
                self.traced.hear(*history);
                let agreed = self.traced.agreed(self.tolerance);
                agreed.map(|agreed| Reply::History(Box::new(agreed)))
            }
            Reply::Noted(told) if told.is_of_all() => self.vote(Reply::Noted(told)),
            // One that still reads the texts: the others may have read them.
            unread @ Reply::Worded(None) => {
                let _enough = self.vote(unread);
                None
            }
            Reply::Refused(Abort::Unreadable(Unreadable::Ahead { .. }))
            | Reply::NotLeader(_)
            | Reply::Discarded(_)
            | Reply::NoReplica
            // Each member's are of another version.
            | Reply::Values(..)
            | Reply::Certified(_)
            | Reply::Listed(_)
            | Reply::Successions(_)
            | Reply::Reshaped(_)
            | Reply::Uncertified
            | Reply::Appended { .. }
            | Reply::Witnessed(_)
            // Each member searches its own index, outside the shard's
            // history: there is nothing to agree on.
            | Reply::Found(..)
            | Reply::Judged(_)
            | Reply::Parted(_)
            | Reply::Noted(_)
            | Reply::Routed(_)
            | Reply::Procedures(_)
            | Reply::Held(_)
            | Reply::Ran(_)
            | Reply::Shares(_)
            // Only a leader has a call made again.
            | Reply::Stopped(_)
            | Reply::Grasped(_)
            | Reply::Proof(_) => None,
            other @ (Reply::Map { .. }
            | Reply::Value(_)
            | Reply::Entries(_)
            | Reply::Ranked(_)
            | Reply::Indexed(_)
            | Reply::Slice(_)
            | Reply::Graph(_)
            | Reply::AsOf(_)
            // Each member has an index of its own, which tells of what the shard
            // held at the moment and of nothing else.
            | Reply::Worded(Some(_))
            | Reply::Moved(_)
            | Reply::Beside(..)
            | Reply::Fate(_)
            | Reply::Locked(_)
            | Reply::Unsettled(_)
            | Reply::Parcel(_)
            | Reply::Digests(_)
            | Reply::Applied(_)
            | Reply::Misrouted(_)
            | Reply::Refused(_)
            | Reply::TooLarge
            | Reply::Failed(_)
            | Reply::Status(_)
            | Reply::Face(..)
            | Reply::Editions(..)
            | Reply::Rollout(_)
            | Reply::Told(_)
            | Reply::Readiness(_)
            | Reply::Rehearsed(_)
            | Reply::Statuses(_)) => self.vote(other),
        }
    }

    /// Whether `reply` is that of a member which is behind, and may tell more
    /// in a moment.
    const fn behind(reply: &Reply) -> bool {
        matches!(
            reply,
            Reply::NoReplica | Reply::Refused(Abort::Unreadable(Unreadable::Ahead { .. }))
        )
    }

    /// What they agree on once all were asked and did not agree on more.
    fn at_last(&self) -> Option<Reply> {
        if let Some(forgotten) = self.traced.forgotten(self.tolerance) {
            return Some(Reply::History(Box::new(forgotten)));
        }
        let unread = self
            .alike
            .iter()
            .find(|(reply, count)| matches!(reply, Reply::Worded(None)) && *count >= self.weak());
        unread.map(|(reply, _)| reply.clone())
    }

    /// Whether any member told of the decided state.
    const fn told(&self) -> bool {
        !self.alike.is_empty() || !self.begun.is_empty() || self.traced.heard() > 0
    }

    /// `f + 1`: enough that one of them is honest.
    const fn weak(&self) -> usize {
        self.tolerance.one_honest()
    }

    /// `2f + 1`: enough that `f + 1` of them are honest.
    const fn strong(&self) -> usize {
        self.tolerance.honest_majority()
    }

    fn vote(&mut self, reply: Reply) -> Option<Reply> {
        let count = if let Some((_, count)) = self.alike.iter_mut().find(|(seen, _)| *seen == reply)
        {
            *count = count.saturating_add(1);
            *count
        } else {
            self.alike.push((reply.clone(), 1));
            1
        };
        (count >= self.weak()).then_some(reply)
    }

    fn begin(&mut self, shard: Shard, at: Version) -> Option<Reply> {
        let index = if let Some(index) = self.begun.iter().position(|(seen, _)| *seen == shard) {
            index
        } else {
            self.begun.push((shard.clone(), Vec::new()));
            self.begun.len().saturating_sub(1)
        };
        let (strong, faults, floor) = (self.strong(), self.tolerance.faults(), self.floor);
        let versions = &mut self.begun.get_mut(index)?.1;
        versions.push(at);
        if versions.len() < strong {
            return None;
        }
        versions.sort_unstable_by(|one, other| other.cmp(one));
        let reached = floor.max(*versions.get(faults)?);
        Some(Reply::Begun { shard, at: reached })
    }
}

/// What a canvass asks through.
pub(super) trait Asks {
    /// Those of `committee` that may be asked of `shard`, in the order to
    /// ask them, and where each is reached.
    fn in_turn(&self, committee: &BTreeSet<NodeId>, shard: ShardId) -> Vec<(NodeId, Peer)>;

    /// Those of `members`, not needed for a call, to ask all the same,
    /// beside those that are: they went away, and it is time to see
    /// whether they are back.
    fn probed(&self, members: &[(NodeId, Peer)]) -> BTreeSet<NodeId>;

    /// What `id`, reached at `peer`, answers to `request`, or why nothing.
    fn answer(
        &self,
        id: NodeId,
        peer: Peer,
        request: &Request,
    ) -> impl Future<Output = Result<Reply, Missed>> + Send;

    /// Notes that each of `members` was asked and did not answer yet.
    fn missed(&self, members: &BTreeSet<NodeId>);
}

/// What the members of a committee asked to make a call answered so far.
#[derive(Debug)]
pub(super) struct Canvass {
    tally: Tally,
    /// Those asked that did not answer yet.
    waiting: BTreeSet<NodeId>,
    /// A member whose answer was lost, or did not come in time, is asked
    /// again, after the rest: with as many members up as must agree, one lost
    /// message, or one that stood still a while, would leave them short.
    lost: Lost,
    /// Those that were behind, the first to say so first.
    behind: VecDeque<(NodeId, Peer)>,
    /// How many times more one of them may be asked.
    catches_up: u8,
    /// What each told that watches what it read from now on.
    told: Vec<(NodeId, Told)>,
}

impl Canvass {
    /// Of a committee of `members`, none asked yet, for a client that saw
    /// the shard at `floor`.
    pub(super) fn new(members: usize, floor: Version) -> Option<Self> {
        Some(Self {
            tally: Tally::new(members)?.above(floor),
            waiting: BTreeSet::new(),
            lost: Lost::default(),
            behind: VecDeque::new(),
            catches_up: CATCHES_UP,
            told: Vec::new(),
        })
    }

    /// What enough members say once all were asked, as [`Tally::at_last`] has
    /// it.
    fn at_last(&self) -> Option<Reply> {
        self.tally.at_last()
    }

    /// How many members to ask for `call` at first, as [`Tally::wanted`].
    pub(super) const fn wants(&self, call: &Call) -> usize {
        self.tally.wanted(call)
    }

    /// Whether all that did not answer yet are of `members`.
    fn waits_only_for(&self, members: &BTreeSet<NodeId>) -> bool {
        self.waiting.is_subset(members)
    }

    /// Tells `through` of those that did not answer yet.
    fn miss(&self, through: &impl Asks) {
        through.missed(&self.waiting);
    }

    /// A member that gave no answer, to ask again.
    pub(super) fn again(&mut self) -> Option<(NodeId, Peer)> {
        self.lost.again()
    }

    /// A member that was behind, to ask again after a pause: with another down the rest are just as many as must agree, and
    /// each of them falls behind for a moment at times. Where no member tells
    /// of the state, the committee may keep the shard no more, and none is
    /// waited for.
    fn catching_up(&mut self) -> Option<(NodeId, Peer)> {
        let left = self.catches_up.checked_sub(1)?;
        let member = self.behind.pop_front().filter(|_| self.tally.told())?;
        self.catches_up = left;
        Some(member)
    }

    /// Notes that `id` was asked.
    pub(super) fn ask(&mut self, id: NodeId) {
        let _new = self.waiting.insert(id);
    }

    /// Takes what `id`, reached at `peer`, answered: the reply enough agree
    /// on, once they do.
    pub(super) fn hear(
        &mut self,
        (id, peer, answer): (NodeId, Peer, Result<Reply, Missed>),
    ) -> Option<Reply> {
        let _waited = self.waiting.remove(&id);
        match answer {
            Ok(reply) => {
                if Tally::behind(&reply) {
                    self.behind.push_back((id, peer));
                }
                let Reply::Told(told) = reply else {
                    return self.tally.add(reply);
                };
                self.told.push((id, (*told).clone()));
                self.tally.add(Reply::Told(Box::new(told.plain())))
            }
            Err(Missed::Unanswered | Missed::Late) => {
                self.lost.lose(id, peer);
                None
            }
        }
    }

    /// Those who found what `reply`, on which enough agree, says, if they watch
    /// it.
    fn into_attended(self, reply: Reply) -> Attended {
        let Reply::Told(agreed) = reply else {
            return Attended::Unwatched(reply);
        };
        let each = self.told.into_iter();
        let alike = each.filter(|(_, told)| told.clone().plain() == *agreed);
        let voices = alike.map(|(id, told)| (Voice::Member(id), told));
        Attended::By(voices.collect())
    }

    /// Those of `committee`, which has `shard`, that did not answer yet and
    /// do not say that they are there in time. `through` is told of them.
    async fn gone(
        &self,
        through: &(impl Asks + Sync),
        time: &impl Time,
        (committee, shard): (&BTreeSet<NodeId>, ShardId),
    ) -> BTreeSet<NodeId> {
        // What a member answers off hand, without a look at its state.
        let request = Request::Shard(shard, Call::Readiness(Digest::component(b"")));
        let asking = &request;
        let members = through.in_turn(committee, shard).into_iter();
        let there =
            members
                .filter(|(id, _)| self.waiting.contains(id))
                .map(|(id, peer)| async move {
                    let answer = through.answer(id, peer, asking);
                    let there = time.within(STATUS_PAUSE, answer).await;
                    there.is_some_and(|said| said.is_ok()).then_some(id)
                });
        let there: BTreeSet<_> = join_all(there).await.into_iter().flatten().collect();
        let gone = self.waiting.difference(&there).copied().collect();
        through.missed(&gone);
        gone
    }
}

/// How many times one [`STATUS_PAUSE`] after another those asked for what takes
/// long may only say that they are there, before one more is asked: an honest
/// member that runs it answers in time, and one that lies may never.
const LULLS: u8 = 12;

/// How many times members that are behind are asked again, after the
/// pauses of an [`Easing`]: for some three seconds.
const CATCHES_UP: u8 = SHORT.saturating_add(11);

/// Makes `call` on the members of `committee`, a Byzantine fault
/// tolerant shard's: the reply enough of them give alike, or `None`
/// when they do not agree. It asks as many as must agree, and once
/// they all answered without agreeing, or none did for a while, one more
/// at a time: in place of one that was silent, behind, or answered
/// otherwise. Once all were asked, those that were behind are asked again, as they
/// catch up. One that still runs what takes long is not silent while it says
/// that it is there. Members that went away are asked now and then beside the
/// others, and none waits for them. The shard is one this client saw at the version beside it.
async fn agree(
    through: &(impl Asks + Sync),
    time: &impl Time,
    committee: &BTreeSet<NodeId>,
    call: Call,
    seen: (ShardId, Version),
) -> Option<Reply> {
    let nobody = BTreeSet::new();
    let (_, agreed) = canvassed((through, time), (committee, &nobody), call, seen).await?;
    Some(agreed)
}

/// What enough members of `committee` find alike as they make `call`, a
/// [`Call::Live`], as [`agree`] has them: each of them watches that from then
/// on. Those `doubted` are asked last.
pub(super) async fn attend(
    with: (&(impl Asks + Sync), &impl Time),
    (committee, doubted): (&BTreeSet<NodeId>, &BTreeSet<NodeId>),
    call: Call,
    seen: (ShardId, Version),
) -> Option<Attended> {
    let (canvass, agreed) = canvassed(with, (committee, doubted), call, seen).await?;
    Some(canvass.into_attended(agreed))
}

/// The reply that enough members give alike, as [`agree`] says, and what the
/// members answered. Those `doubted` are asked last.
async fn canvassed(
    (through, time): (&(impl Asks + Sync), &impl Time),
    (committee, doubted): (&BTreeSet<NodeId>, &BTreeSet<NodeId>),
    call: Call,
    (shard, floor): (ShardId, Version),
) -> Option<(Canvass, Reply)> {
    let mut canvass = Canvass::new(committee.len(), floor)?;
    let wanted = canvass.wants(&call);
    let takes = call.takes();
    let mut lulls = 0..LULLS;
    let mut easing = Easing::default();
    let request = Request::Shard(shard, call);
    let mut members = through.in_turn(committee, shard);
    members.sort_by_key(|(id, _)| doubted.contains(id));
    let rest = members.split_off(wanted.min(members.len()));
    let probed = through.probed(&rest);
    let (beside, rest): (Vec<_>, Vec<_>) =
        rest.into_iter().partition(|(id, _)| probed.contains(id));
    let mut rest = rest.into_iter();
    let asking = &request;
    let ask = |(id, peer): (NodeId, Peer)| async move {
        let answer = through.answer(id, peer.clone(), asking).await;
        (id, peer, answer)
    };
    let mut asked = FuturesUnordered::new();
    for member in beside.into_iter().chain(members) {
        canvass.ask(member.0);
        asked.push(ask(member));
    }
    while !asked.is_empty() {
        let heard = time.within(STATUS_PAUSE, asked.next()).await;
        let heard = heard.flatten();
        // One that went away would keep the caller waiting: another is
        // asked beside it.
        let mut silent = heard.is_none();
        let agreed = if let Some(heard) = heard {
            canvass.hear(heard)
        } else if takes == Takes::Long {
            // Boxed: few calls take long, and each would be larger for it.
            let gone = Box::pin(canvass.gone(through, time, (committee, shard))).await;
            silent = match (gone.is_empty(), lulls.next()) {
                (true, Some(_)) => false,
                (true, None) | (false, _) => true,
            };
            None
        } else {
            canvass.miss(through);
            None
        };
        if let Some(agreed) = agreed {
            // What the others would answer is of no use any more.
            drop(asked);
            return Some((canvass, agreed));
        }
        let more = silent || canvass.waits_only_for(&probed);
        let next = || rest.next().or_else(|| canvass.again());
        if let Some(member) = more.then(next).flatten() {
            canvass.ask(member.0);
            asked.push(ask(member));
        } else if (silent || asked.is_empty())
            && let Some(member) = canvass.catching_up()
        {
            // What was silent took a pause already.
            if !silent {
                time.pause(easing.next()).await;
            }
            canvass.ask(member.0);
            asked.push(ask(member));
        }
    }
    drop(asked);
    let agreed = canvass.at_last()?;
    Some((canvass, agreed))
}

/// Reads what `call` asks of the shard that `committee` keeps, as [`agree`]
/// does.
///
/// Members apply each version at a moment of their own, so while the shard is
/// written to no two of them read the newest values at the same one: they first
/// agree on a version that is as new as any this client saw, and then on what
/// the keys held at that. Values that come to more than the read may carry are
/// refused with their size, as a member refuses them.
pub(super) async fn read(
    through: &(impl Asks + Sync),
    time: &impl Time,
    committee: &BTreeSet<NodeId>,
    (call, (shard, floor)): (Call, (ShardId, Version)),
) -> Option<Reply> {
    let asked = |one| agree(through, time, committee, one, (shard, floor));
    let Call::Latest(keys, quota) = call else {
        return asked(call).await;
    };
    let begun = asked(Call::Begin).await?;
    let Reply::Begun { at, .. } = begun else {
        return Some(begun);
    };
    let reads = keys.into_iter().map(|key| asked(Call::Get { at, key }));
    let mut reads = stream::iter(reads).buffered(KEYS_AT_ONCE);
    let mut values = quota.gather();
    while let Some(read) = reads.next().await {
        let reply = read?;
        let Reply::Value(value) = reply else {
            return Some(reply);
        };
        values.add(value.as_ref().map_or(0, Vec::len), || value);
    }
    Some(match values.all() {
        Ok(values) => Reply::Values(at, values),
        Err(much) => Reply::Refused(Abort::Failed(much)),
    })
}

/// How many keys a client asks a committee for at once.
const KEYS_AT_ONCE: usize = 64;

/// What the first of the two finds, or the other when that finds nothing.
pub(super) async fn either<A>(
    one: impl Future<Output = Option<A>>,
    other: impl Future<Output = Option<A>>,
) -> Option<A> {
    match select(pin!(one), pin!(other)).await {
        Either::Left((Some(found), _)) | Either::Right((Some(found), _)) => Some(found),
        Either::Left((None, other)) => other.await,
        Either::Right((None, one)) => one.await,
    }
}

/// How often a member that gave no answer is asked again. One that stood still
/// may be back within the time that the whole call has, which holds three waits
/// for an answer; and it forgot the connection by then, which the next request
/// on that finds.
const REPEATS: u8 = 3;

/// The members that gave no answer to a call: each is asked again, after the
/// rest.
#[derive(Debug, Default)]
struct Lost {
    /// Those to ask again, the last lost first.
    lost: Vec<(NodeId, Peer)>,
    /// How often each was asked again already.
    again: BTreeMap<NodeId, u8>,
}

impl Lost {
    /// Notes that `id`, reached at `peer`, gave no answer.
    fn lose(&mut self, id: NodeId, peer: Peer) {
        let asked = self.again.get(&id).copied().unwrap_or(0);
        if asked < REPEATS {
            self.lost.push((id, peer));
        }
    }

    /// The member to ask again, if any is left.
    fn again(&mut self) -> Option<(NodeId, Peer)> {
        let (id, peer) = self.lost.pop()?;
        let asked = self.again.entry(id).or_default();
        *asked = asked.saturating_add(1);
        Some((id, peer))
    }
}

/// What members of a committee told so far of what their shard changed.
#[derive(Debug, Default)]
struct Traced {
    changed: Vec<(Shard, Changes)>,
    /// Since when those know all that forgot what was asked for.
    forgotten: Vec<Deadline>,
    /// How many say that the space does not have it kept.
    unkept: usize,
}

impl Traced {
    /// Takes in what one more member told.
    fn hear(&mut self, history: History) {
        match history {
            History::Changed { shard, changes } => self.changed.push((shard, changes)),
            History::Forgotten(since) => self.forgotten.push(since),
            History::Unkept => self.unkept = self.unkept.saturating_add(1),
            // What it does not know the meaning of says nothing.
            _ => {}
        }
    }

    /// How many members told.
    #[must_use]
    const fn heard(&self) -> usize {
        let knowing = self.changed.len().saturating_add(self.forgotten.len());
        knowing.saturating_add(self.unkept)
    }

    /// What so many of a committee of this `tolerance` tell alike that one of
    /// them is honest, up to the latest moment they do. Not before so many told
    /// that as many of those are honest: they know more than one that lies
    /// makes believe there is.
    #[must_use]
    fn agreed(&self, tolerance: Tolerance) -> Option<History> {
        let (strong, weak) = (tolerance.honest_majority(), tolerance.one_honest());
        if self.heard() < strong {
            return None;
        }
        if self.unkept >= weak {
            return Some(History::Unkept);
        }
        let moments: BTreeSet<_> = self.changed.iter().map(|(_, told)| told.until).collect();
        moments.into_iter().rev().find_map(|until| {
            let up_to: Vec<_> = self
                .changed
                .iter()
                .filter(|(_, told)| told.until >= until)
                .map(|(shard, told)| (shard, by(told, until)))
                .collect();
            let alike = |one: &&(&Shard, &[Entry])| up_to.iter().filter(|told| told == one).count();
            let (shard, entries) = up_to.iter().find(|one| alike(one) >= weak)?;
            Some(History::Changed {
                shard: (*shard).clone(),
                changes: Changes::new(entries.to_vec(), until),
            })
        })
    }

    /// Since when so many know all that one of them is honest, if as many
    /// forgot what was asked for: what to go by once all members were asked,
    /// and did not agree on more.
    #[must_use]
    fn forgotten(&self, tolerance: Tolerance) -> Option<History> {
        let mut since = self.forgotten.clone();
        since.sort_unstable();
        let last = tolerance.one_honest().checked_sub(1)?;
        since.get(last).copied().map(History::Forgotten)
    }
}

/// Those of `told` that committed by `until`.
fn by(told: &Changes, until: Deadline) -> &[Entry] {
    let count = told.entries.partition_point(|entry| entry.moment <= until);
    told.entries.get(..count).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::future::{pending, poll_fn};
    use std::mem::replace;
    use std::task::Poll;

    use futures_util::FutureExt as _;
    use oleaph_feed::Act;
    use oleaph_graph::GlobalVertexId;
    use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
    use oleaph_storage::{Abort, Access, Deadline, End, Failure, Quota, Span, Unreadable, Version};
    use parking_lot::Mutex;

    use super::super::tests::{Stopped, node, peer};
    use super::{
        Asks, BTreeSet, CATCHES_UP, Canvass, Changes, Entry, History, LULLS, Missed, NodeId, Peer,
        REPEATS, Request, Tally, Tolerance, Traced, agree, either, read,
    };
    use crate::remote::{Call, Fit, Fits, Noted, Query, Reply, Since};

    /// Members that run a query until they were looked at so many times, or
    /// for good, and may not even say that they are there.
    #[derive(Debug, Default)]
    struct Running {
        looks: BTreeMap<u64, u8>,
        away: BTreeSet<u64>,
        asked: Mutex<Vec<NodeId>>,
        missed: Mutex<BTreeSet<NodeId>>,
    }

    /// Is ready the next time it is looked at.
    async fn look_again() {
        let mut looked = Poll::Pending;
        poll_fn(|context| {
            context.waker().wake_by_ref();
            replace(&mut looked, Poll::Ready(()))
        })
        .await;
    }

    impl Asks for Running {
        fn in_turn(&self, committee: &BTreeSet<NodeId>, _shard: ShardId) -> Vec<(NodeId, Peer)> {
            committee.iter().map(|id| (*id, peer(1))).collect()
        }

        fn probed(&self, _members: &[(NodeId, Peer)]) -> BTreeSet<NodeId> {
            BTreeSet::new()
        }

        async fn answer(
            &self,
            id: NodeId,
            _peer: Peer,
            request: &Request,
        ) -> Result<Reply, Missed> {
            if self.away.contains(&id.get()) {
                return pending().await;
            }
            if !matches!(request, Request::Shard(_, Call::Query(_))) {
                return Ok(Reply::NoReplica);
            }
            self.asked.lock().push(id);
            let Some(looks) = self.looks.get(&id.get()) else {
                return pending().await;
            };
            for _ in 1..*looks {
                look_again().await;
            }
            Ok(Reply::Value(None))
        }

        fn missed(&self, members: &BTreeSet<NodeId>) {
            self.missed.lock().extend(members);
        }
    }

    impl Running {
        /// What the members come to, whom of them ran it, and whom the
        /// client takes for gone.
        fn queried(self) -> (Option<Reply>, Vec<NodeId>, BTreeSet<NodeId>) {
            let read = crate::fixture::call("get", &["a"]).with_access(Access::Read);
            let query = Query::new(Version::new(1), Deadline::ZERO, read).unwrap();
            let committee = (1..=4).map(node).collect();
            let shard = (ShardId::FIRST, Version::ZERO);
            let call = Call::Query(Box::new(query));
            let time = Stopped::default();
            let agreed = agree(&self, &time, &committee, call, shard)
                .now_or_never()
                .unwrap();
            (agreed, self.asked.into_inner(), self.missed.into_inner())
        }
    }

    #[test]
    fn members_that_run_a_query_for_long_are_waited_for_while_they_are_there() {
        let agreed = Some(Reply::Value(None));
        let long = Running {
            looks: [(1, 5), (2, LULLS)].into(),
            ..Running::default()
        };
        let both = vec![node(1), node(2)];
        assert_eq!(long.queried(), (agreed.clone(), both, BTreeSet::new()));
        let away = Running {
            looks: [(2, 5), (3, 1)].into(),
            away: [1].into(),
            ..Running::default()
        };
        let others = vec![node(2), node(3)];
        assert_eq!(
            away.queried(),
            (agreed.clone(), others, [node(1)].into()),
            "another in place of one that is gone, at once"
        );
        let lying = Running {
            looks: [(2, 5), (3, 1)].into(),
            ..Running::default()
        };
        let three = vec![node(1), node(2), node(3)];
        assert_eq!(
            lying.queried(),
            (agreed, three, BTreeSet::new()),
            "another beside one that is there and never answers"
        );
    }

    /// Members each of which applied another version: the first to the third
    /// the versions 6 to 8, and one more the version 1 alone. What a key holds
    /// is the version it is read at, and the key `moved` is not theirs.
    #[derive(Debug)]
    struct Apart;

    impl Asks for Apart {
        fn in_turn(&self, committee: &BTreeSet<NodeId>, _shard: ShardId) -> Vec<(NodeId, Peer)> {
            committee.iter().map(|id| (*id, peer(1))).collect()
        }

        fn probed(&self, _members: &[(NodeId, Peer)]) -> BTreeSet<NodeId> {
            BTreeSet::new()
        }

        async fn answer(
            &self,
            id: NodeId,
            _peer: Peer,
            request: &Request,
        ) -> Result<Reply, Missed> {
            let applied = if id == node(4) {
                1
            } else {
                id.get().saturating_add(5)
            };
            let newest = Version::new(applied);
            Ok(match request {
                Request::Shard(_, Call::Begin) => begun(&Shard::first(), newest.get()),
                Request::Shard(_, Call::Get { at, .. }) if *at > newest => {
                    let ahead = Unreadable::Ahead { at: *at, newest };
                    Reply::Refused(Abort::Unreadable(ahead))
                }
                Request::Shard(_, Call::Get { key, .. }) if key == b"moved" => {
                    Reply::Misrouted(Shard::first())
                }
                Request::Shard(_, Call::Get { at, key }) => {
                    let held = [key.as_slice(), &at.get().to_le_bytes()].concat();
                    Reply::Value(Some(held))
                }
                Request::Map | Request::Shard(..) | _ => Reply::NoReplica,
            })
        }

        fn missed(&self, _members: &BTreeSet<NodeId>) {}
    }

    #[test]
    fn members_that_apply_versions_at_moments_of_their_own_agree_on_the_newest_values() {
        let within = |keys: &[&str], floor, quota| {
            let committee = (1..=4).map(node).collect();
            let keys = keys.iter().map(|key| key.as_bytes().to_vec()).collect();
            let shard = (ShardId::FIRST, Version::new(floor));
            let time = Stopped::default();
            let latest = Call::Latest(keys, quota);
            read(&Apart, &time, &committee, (latest, shard))
                .now_or_never()
                .unwrap()
        };
        let newest = |keys: &[&str], floor| within(keys, floor, Quota::MOST);
        let held = |keys: &[&str], at: u64| {
            let held = |key: &&str| Some([key.as_bytes(), &at.to_le_bytes()].concat());
            let values = keys.iter().map(held).collect();
            Some(Reply::Values(Version::new(at), values))
        };
        let keys = ["b", "a", "b"];
        assert_eq!(newest(&keys, 0), held(&keys, 7), "in the order asked");
        assert_eq!(newest(&[], 0), held(&[], 7));
        assert_eq!(newest(&["a"], 9), None, "none is as far as the client saw");
        assert_eq!(
            newest(&["a", "moved"], 0),
            Some(Reply::Misrouted(Shard::first()))
        );
        let size = 3 * Quota::weigh(9);
        assert_eq!(within(&keys, 0, Quota::of(size)), held(&keys, 7), "fits");
        assert_eq!(
            within(&keys, 0, Quota::of(size - 1)),
            Some(Reply::Refused(Abort::Failed(Failure::TooMuch(size)))),
            "its size and none of it"
        );
    }

    #[test]
    fn what_finds_nothing_leaves_it_to_the_other() {
        let first = |one: Option<u8>, other: Option<u8>| {
            let late = async {
                look_again().await;
                other
            };
            let early = either(async { one }, late);
            futures_util::pin_mut!(early);
            let mut polls = (0..3).filter_map(|_| early.as_mut().now_or_never());
            polls.next().unwrap()
        };
        assert_eq!(first(Some(1), Some(2)), Some(1));
        assert_eq!(first(None, Some(2)), Some(2));
        assert_eq!(first(Some(1), None), Some(1));
        assert_eq!(first(None, None), None);
    }

    /// Members of which the first is down, which it takes [`REPEATS`] more asks to
    /// give up on, and the second behind until it was asked so many times.
    #[derive(Debug)]
    struct Behind {
        until: usize,
        asked: Mutex<Vec<u64>>,
        others: Reply,
    }

    impl Asks for Behind {
        fn in_turn(&self, committee: &BTreeSet<NodeId>, _shard: ShardId) -> Vec<(NodeId, Peer)> {
            committee.iter().map(|id| (*id, peer(1))).collect()
        }

        fn probed(&self, _members: &[(NodeId, Peer)]) -> BTreeSet<NodeId> {
            BTreeSet::new()
        }

        async fn answer(
            &self,
            id: NodeId,
            _peer: Peer,
            _request: &Request,
        ) -> Result<Reply, Missed> {
            let mut asked = self.asked.lock();
            asked.push(id.get());
            match id.get() {
                1 => Err(Missed::Late),
                2 if asked.iter().filter(|of| **of == 2).count() < self.until => {
                    Ok(Reply::NoReplica)
                }
                2 => Ok(begun(&Shard::first(), 5)),
                _ => Ok(self.others.clone()),
            }
        }

        fn missed(&self, _members: &BTreeSet<NodeId>) {}
    }

    impl Behind {
        /// What the members come to, whom of them was asked in order, and how
        /// many pauses it took.
        fn begins(until: usize, others: Reply) -> (Option<Reply>, Vec<u64>, u32) {
            let asked = Mutex::default();
            let members = Self {
                until,
                asked,
                others,
            };
            let committee = (1..=4).map(node).collect();
            let shard = (ShardId::FIRST, Version::ZERO);
            let time = Stopped::default();
            let agreed = agree(&members, &time, &committee, Call::Begin, shard)
                .now_or_never()
                .unwrap();
            (agreed, members.asked.into_inner(), time.paused())
        }
    }

    #[test]
    fn a_member_that_is_behind_is_asked_again_as_it_catches_up() {
        let told = begun(&Shard::first(), 5);
        assert_eq!(
            Behind::begins(3, told.clone()),
            (Some(told.clone()), vec![1, 2, 3, 4, 1, 1, 1, 2, 2], 2),
            "with another down it takes this one"
        );
        let tries = usize::from(CATCHES_UP);
        let (agreed, asked, pauses) = Behind::begins(tries + 2, told);
        let repeats = usize::from(REPEATS);
        let asks = 4 + repeats + tries;
        assert_eq!((agreed, asked.len()), (None, asks), "not for good");
        assert_eq!(pauses, u32::from(CATCHES_UP));
        assert_eq!(
            Behind::begins(2, Reply::NoReplica),
            (None, vec![1, 2, 3, 4, 1, 1, 1], 0),
            "where none keeps the shard there is nothing to wait for"
        );
    }

    #[test]
    fn that_changes_are_forgotten_is_told_once_all_were_asked() {
        let forgotten = |at| History::Forgotten(Deadline::from_millis(at));
        let told = Reply::History(Box::new(forgotten(7)));
        let mut tally = committee_of(4);
        for _ in 0..3 {
            assert_eq!(tally.add(told.clone()), None, "the others may know them");
        }
        assert!(tally.told());
        assert_eq!(tally.at_last(), Some(told.clone()));
        let (agreed, asked, _pauses) = Behind::begins(1, told.clone());
        let all = vec![1, 2, 3, 4, 1, 1, 1];
        assert_eq!((agreed, asked), (Some(told), all));
        assert_eq!(committee_of(4).at_last(), None);
    }

    #[test]
    fn how_well_texts_go_is_what_enough_members_tell_alike() {
        let fits = |score| {
            let vertex = GlobalVertexId::from_bits(7).unwrap();
            Reply::Worded(Some(Fits::new(vec![vec![Fit::new(vertex, score)]])))
        };
        let mut tally = committee_of(4);
        assert_eq!(tally.add(fits(0.5)), None);
        assert_eq!(tally.add(fits(0.25)), None, "one of them lies");
        assert_eq!(tally.add(fits(0.5)), Some(fits(0.5)));
    }

    #[test]
    fn that_texts_are_still_read_is_told_once_all_were_asked() {
        let unread = Reply::Worded(None);
        let mut tally = committee_of(4);
        assert_eq!(tally.add(unread.clone()), None);
        assert_eq!(tally.at_last(), None, "only one says so");
        assert_eq!(
            tally.add(unread.clone()),
            None,
            "the others may have read them"
        );
        assert_eq!(tally.at_last(), Some(unread));
    }

    #[test]
    fn enough_members_tell_the_same_of_what_changed() {
        let unkept = Reply::History(Box::new(History::Unkept));
        let mut tally = committee_of(4);
        let said = [(); 3].map(|()| tally.add(unkept.clone()));
        assert_eq!(said, [None, None, Some(unkept)]);
        let since = Since::new(Deadline::ZERO, Deadline::ZERO);
        assert_eq!(tally.wanted(&Call::History(since)), 3);
    }

    #[test]
    fn a_member_is_behind_that_tells_of_what_was() {
        let ahead = Reply::Refused(Abort::Unreadable(Unreadable::Ahead {
            at: Version::new(9),
            newest: Version::new(3),
        }));
        assert!(Tally::behind(&ahead));
        assert!(!Tally::behind(&value(1)));
    }

    #[track_caller]
    fn committee_of(members: usize) -> Tally {
        Tally::new(members).unwrap()
    }

    fn value(byte: u8) -> Reply {
        Reply::Value(Some(vec![byte]))
    }

    fn begun(shard: &Shard, at: u64) -> Reply {
        Reply::Begun {
            shard: shard.clone(),
            at: Version::new(at),
        }
    }

    #[test]
    fn a_committee_of_four_tolerates_one_liar() {
        let tally = committee_of(4);
        assert_eq!(tally.wanted(&Call::Begin), 3, "begin: 2f + 1");
        let get = Call::Get {
            at: Version::new(1),
            key: b"k".to_vec(),
        };
        assert_eq!(tally.wanted(&get), 2, "read: f + 1");
        assert_eq!(committee_of(1).wanted(&Call::Begin), 1, "one member");
        assert_eq!(committee_of(7).wanted(&Call::Begin), 5, "seven: f = 2");
        assert_eq!(committee_of(6).wanted(&get), 2, "six: f = 1");
        assert!(Tally::new(0).is_none(), "none to agree");
    }

    #[test]
    fn a_reply_holds_once_f_plus_one_give_it() {
        let mut tally = committee_of(4);
        assert_eq!(tally.add(value(6)), None, "the liar");
        assert_eq!(tally.add(value(1)), None, "one honest");
        assert_eq!(tally.add(value(1)), Some(value(1)), "two alike");
    }

    #[test]
    fn what_each_member_does_for_itself_is_nothing_to_agree_on() {
        let mut tally = committee_of(4);
        let turn = || Reply::Noted(Noted::Turn(3));
        assert_eq!([(); 2].map(|()| tally.add(turn())), [None, Some(turn())]);
        // Or no Byzantine fault tolerant shard would take the word of an app.
        let heard = || Reply::Noted(Noted::Heard);
        assert_eq!([(); 2].map(|()| tally.add(heard())), [None, Some(heard())]);
        for own in [Noted::Taken, Noted::Lacking(None)] {
            let told = [(); 2].map(|()| tally.add(Reply::Noted(own.clone())));
            assert_eq!(told, [None, None], "{own:?}");
        }
    }

    #[test]
    fn a_member_behind_the_version_is_not_counted() {
        let mut tally = committee_of(4);
        let ahead = Reply::Refused(Abort::Unreadable(Unreadable::Ahead {
            at: Version::new(9),
            newest: Version::new(3),
        }));
        for silent in [
            ahead,
            Reply::NotLeader(None),
            Reply::Discarded(None),
            Reply::NoReplica,
        ] {
            assert_eq!(tally.add(silent.clone()), None, "{silent:?}");
            assert_eq!(tally.add(silent.clone()), None, "{silent:?} again");
        }
        assert_eq!(tally.add(value(1)), None, "one");
        assert_eq!(tally.add(value(1)), Some(value(1)), "two");
    }

    #[test]
    fn a_begin_takes_the_version_f_plus_one_reached() {
        let shard = Shard::first();
        let mut tally = committee_of(4);
        assert_eq!(tally.add(begun(&shard, 100)), None, "the liar, far ahead");
        assert_eq!(tally.add(begun(&shard, 7)), None, "behind");
        assert_eq!(
            tally.add(begun(&shard, 9)),
            Some(begun(&shard, 9)),
            "the second highest of three"
        );
        let mut low = committee_of(4);
        assert_eq!(low.add(begun(&shard, 0)), None, "the liar, far behind");
        assert_eq!(low.add(begun(&shard, 9)), None, "one");
        assert_eq!(low.add(begun(&shard, 8)), Some(begun(&shard, 8)), "not 0");
        let mut one = committee_of(1);
        assert_eq!(one.add(begun(&shard, 5)), Some(begun(&shard, 5)), "alone");
    }

    #[test]
    fn a_reply_older_than_what_the_client_saw_is_not_taken() {
        let shard = Shard::first();
        let saw = || committee_of(4).above(Version::new(5));
        let mut behind = saw();
        assert_eq!(behind.add(begun(&shard, 3)), None, "one");
        assert_eq!(behind.add(begun(&shard, 4)), None, "two");
        assert_eq!(behind.add(begun(&shard, 5)), Some(begun(&shard, 5)));
        let mut ahead = saw();
        assert_eq!(ahead.add(begun(&shard, 6)), None, "one");
        assert_eq!(ahead.add(begun(&shard, 7)), None, "two");
        assert_eq!(ahead.add(begun(&shard, 8)), Some(begun(&shard, 7)));
    }

    #[test]
    fn a_begin_counts_each_shard_apart() {
        let shard = Shard::first();
        let forged = Shard::whole(SpaceId::new(3), ShardId::new(4));
        let mut tally = committee_of(4);
        assert_eq!(tally.add(begun(&forged, 9)), None, "forged");
        assert_eq!(tally.add(begun(&shard, 5)), None, "one");
        assert_eq!(tally.add(begun(&forged, 9)), None, "forged again");
        assert_eq!(tally.add(begun(&shard, 6)), None, "two");
        assert_eq!(tally.add(begun(&shard, 4)), Some(begun(&shard, 5)), "three");
    }
    #[test]
    fn as_many_as_must_agree_are_asked_at_once_and_waited_for_until_they_answer() {
        let mut canvass = Canvass::new(4, Version::ZERO).unwrap();
        let (at, key) = (Version::ZERO, b"k".to_vec());
        assert_eq!(canvass.wants(&Call::Get { at, key }), 2);
        assert_eq!(canvass.wants(&Call::Begin), 3);
        let [one, two] = [1, 2].map(node);
        canvass.ask(one);
        canvass.ask(two);
        assert_eq!(canvass.waiting, [one, two].into());
        assert_eq!(canvass.hear((one, peer(1), Err(Missed::Late))), None);
        assert_eq!(canvass.waiting, [two].into());
    }

    #[test]
    fn a_member_that_gave_no_answer_is_asked_again() {
        let mut canvass = Canvass::new(1, Version::ZERO).unwrap();
        let (one, at) = (node(1), peer(1));
        for missed in [Missed::Late, Missed::Late, Missed::Unanswered] {
            assert_eq!(canvass.hear((one, at.clone(), Err(missed))), None);
            assert_eq!(canvass.again(), Some((one, at.clone())), "{missed:?}");
            assert_eq!(canvass.again(), None, "once for each");
        }
        assert_eq!(canvass.hear((one, at, Err(Missed::Late))), None);
        assert_eq!(canvass.again(), None, "not for good");
    }

    /// A member that knows what committed by `until`, of what did at `moments`.
    fn knows(moments: &[u64], until: u64) -> History {
        let entries = moments.iter().map(|moment| {
            let key = moment.to_string().into_bytes();
            Entry::new(Version::new(*moment), at(*moment), vec![Act::Removed(key)])
        });
        History::Changed {
            shard: shard(),
            changes: Changes::new(entries.collect(), at(until)),
        }
    }

    fn shard() -> Shard {
        let span = Span::new([], End::Unbounded).unwrap();
        Shard::new(SpaceId::DEFAULT, ShardId::new(1), span, Epoch::new(0))
    }

    fn at(moment: u64) -> Deadline {
        Deadline::from_millis(moment)
    }

    /// What a committee of four agrees on when these told.
    fn of_four(told: impl IntoIterator<Item = History>) -> Traced {
        let mut traced = Traced::default();
        told.into_iter().for_each(|history| traced.hear(history));
        traced
    }

    fn four() -> Tolerance {
        Tolerance::of(4).unwrap()
    }

    #[test]
    fn they_agree_as_far_as_two_of_four_know() {
        let told = of_four([knows(&[1, 2, 5], 6), knows(&[1, 2], 4), knows(&[1], 1)]);
        assert_eq!(told.agreed(four()), Some(knows(&[1, 2], 4)));
    }

    //= docs/changes.md#what-it-promises
    //# One that lies can neither make a change up nor hide one.
    #[test]
    fn one_that_lies_neither_adds_nor_hides_a_change() {
        let more = of_four([knows(&[1, 2, 3], 9), knows(&[1, 2], 4), knows(&[1, 2], 3)]);
        assert_eq!(more.agreed(four()), Some(knows(&[1, 2], 3)));
        let less = of_four([knows(&[1], 9), knows(&[1, 2], 4), knows(&[1, 2], 4)]);
        assert_eq!(less.agreed(four()), Some(knows(&[1, 2], 4)));
    }

    #[test]
    fn one_that_knows_nothing_new_does_not_hold_the_others_up() {
        let mut told = of_four([knows(&[], 0), knows(&[1, 2], 4)]);
        assert_eq!(
            told.agreed(four()),
            None,
            "one that lies may be the first to tell"
        );
        told.hear(knows(&[1, 2], 5));
        assert_eq!(told.agreed(four()), Some(knows(&[1, 2], 4)));
    }

    #[test]
    fn what_two_forgot_is_forgotten_only_when_no_two_know_it() {
        let since = |moment| History::Forgotten(at(moment));
        let mut told = of_four([since(3), since(7), knows(&[1, 2], 4)]);
        assert_eq!(told.agreed(four()), None);
        assert_eq!(
            told.forgotten(four()),
            Some(since(7)),
            "two know all since then"
        );
        told.hear(knows(&[1, 2], 4));
        assert_eq!(told.agreed(four()), Some(knows(&[1, 2], 4)));
        assert_eq!(of_four([since(3)]).forgotten(four()), None);
    }

    #[test]
    fn two_of_four_say_that_it_is_not_kept() {
        let told = of_four([History::Unkept, knows(&[1], 1), History::Unkept]);
        assert_eq!(told.agreed(four()), Some(History::Unkept));
    }
}
