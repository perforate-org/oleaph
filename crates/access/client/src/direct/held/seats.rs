//! The nodes that are to keep a chunk, and what they are asked about it.

use std::collections::BTreeSet;
use std::iter;
use std::pin::pin;

use futures_util::future::{Either, join_all, pending, select};
use futures_util::stream::FuturesUnordered;
use futures_util::{Stream, StreamExt as _};
use oleaph_consensus::{NodeId, Tolerance};
use oleaph_meta::Assurance;
use oleaph_meta::keepers::layout::{Group, Layout};
use oleaph_pieces::Code;
use oleaph_shard::{NamespaceId, ShardId};

use super::PATIENCE;
use crate::Shards;
use crate::remote::{Call, Chunk, ChunkName, Gathered, Part, Reply, Request, Share, Sharing};
use crate::shards::Error;

/// How these nodes are reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Among {
    /// As the replicas of a shard, trusted not to lie.
    Replicas(ShardId),
    /// As the members of the committee of a shard, some of which may lie.
    Committee(ShardId),
    /// As keepers of what is of a namespace.
    Keepers(NamespaceId),
}

impl Among {
    /// Asks `node`, one of them, `sharing`: its reply, or `None` when it did
    /// not answer in time.
    async fn ask(self, shards: &impl Shards, node: NodeId, sharing: Sharing) -> Option<Reply> {
        let request = match self {
            Self::Replicas(shard) | Self::Committee(shard) => {
                Request::Shard(shard, Call::Share(sharing))
            }
            Self::Keepers(namespace) => Request::Share(namespace, sharing),
        };
        shards.ask_one(node, request).await
    }
}

/// What a node that is to keep a part of a chunk answered when it was to show
/// that it has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Audited {
    /// It showed it.
    Kept,
    /// It says that it lacks it, or keeps no chunks here.
    Lacking,
    /// It showed something else, or that it cannot read it.
    Wrong,
    /// It did not answer.
    Silent,
}

/// The nodes that are to keep a chunk, each with the part it is to keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seats {
    among: Among,
    seats: Vec<(NodeId, Part)>,
}

impl Seats {
    /// The nodes that hold `shard`, which is kept as `assurance` says:
    /// `None` for no nodes.
    ///
    /// Each replica of a crash fault tolerant one keeps the whole. Each
    /// member of the committee of a Byzantine fault tolerant one keeps a
    /// piece, in the order of their ids, of a code that makes the chunk of
    /// all of them but as many as may lie, and one more. The whole is let go
    /// of once every member says that it has its piece, so that the chunk
    /// then outlasts the loss of one, whoever lied. A committee too small to
    /// outlast a liar keeps the whole.
    pub(super) fn of_shard(
        shard: ShardId,
        assurance: Assurance,
        nodes: BTreeSet<NodeId>,
    ) -> Option<Self> {
        let (among, code) = match assurance {
            Assurance::Cft => (Among::Replicas(shard), None),
            Assurance::Bft | _ => (Among::Committee(shard), code_of(nodes.len())),
        };
        let parts = code
            .into_iter()
            .flat_map(|code| code.indexes().map(move |index| Part::of(code, index)));
        let parts = parts.chain(iter::repeat(Part::Whole));
        (!nodes.is_empty()).then(|| Self {
            among,
            seats: nodes.into_iter().zip(parts).collect(),
        })
    }

    /// The keepers `layout` seats for the chunk named `name` of `namespace`.
    pub(super) fn of_keepers(namespace: NamespaceId, layout: &Layout, name: ChunkName) -> Self {
        let code = layout.code();
        let parts = code.indexes().map(|index| Part::of(code, index));
        let nodes = layout.seats(Group::of(name.as_bytes()));
        Self {
            among: Among::Keepers(namespace),
            seats: nodes.iter().copied().zip(parts).collect(),
        }
    }

    /// The part that `node` is to keep, if any.
    #[must_use]
    pub fn part_of(&self, node: NodeId) -> Option<Part> {
        let mut seats = self.seats.iter();
        seats.find(|(id, _)| *id == node).map(|(_, part)| *part)
    }

    /// The nodes.
    pub fn nodes(&self) -> impl Iterator<Item = NodeId> {
        self.seats.iter().map(|(node, _)| *node)
    }

    /// Has `node` show that it has its part of the chunk that `own` is of, by
    /// the leaf of it that `draw` picks: `None` when it is to keep none, or
    /// `own`, which the asker trusts, does not tell what its part hashes to.
    pub(super) async fn audit(
        &self,
        shards: &impl Shards,
        own: &[Share],
        (node, draw): (NodeId, u64),
    ) -> Option<Audited> {
        let part = self.part_of(node)?;
        let challenge = own.iter().find_map(|share| share.challenge(part, draw))?;
        Some(
            match self.among.ask(shards, node, challenge.question()).await {
                None => Audited::Silent,
                Some(Reply::Proof(proof)) if challenge.is_met_by(&proof) => Audited::Kept,
                Some(Reply::Shares(_) | Reply::NoReplica) => Audited::Lacking,
                Some(_) => Audited::Wrong,
            },
        )
    }

    /// The first of the nodes, for what one of them alone is to do.
    #[must_use]
    pub fn first(&self) -> Option<NodeId> {
        self.seats.first().map(|(node, _)| *node)
    }

    /// The part that the first of them is to keep: those of the others are
    /// like it.
    fn kind(&self) -> Part {
        self.seats.first().map_or(Part::Whole, |(_, part)| *part)
    }

    /// How many of them may fail, as the shard whose nodes they are tolerates
    /// that: a minority of the replicas, or as many of a committee as it
    /// reaches a quorum without.
    pub(super) fn faults(&self) -> usize {
        let nodes = self.seats.len();
        match self.among {
            Among::Committee(_) => Tolerance::of(nodes).map_or(0, Tolerance::faults),
            Among::Replicas(_) | Among::Keepers(_) => nodes.saturating_sub(1).div_euclid(2),
        }
    }

    /// How many of them are to hold what they are handed for the chunk to
    /// outlast that `lost` of them are lost: of the nodes of a shard, all but
    /// so many, and of keepers, as many as make it and so many more, or as
    /// many as there are.
    fn outlasting(&self, lost: usize) -> usize {
        let nodes = self.seats.len();
        match (self.among, self.kind()) {
            (Among::Replicas(_) | Among::Committee(_), _) => nodes.saturating_sub(lost),
            (Among::Keepers(_), Part::Piece(code, _)) => {
                usize::from(code.data()).saturating_add(lost).min(nodes)
            }
            (Among::Keepers(_), Part::Whole) => lost.saturating_add(1).min(nodes),
        }
    }

    /// `part` of the chunk that `own` is of, from the one of them that is to
    /// keep it, or, where each keeps the whole, from the first that has it.
    ///
    /// A member that came to a committee, or left it, moved the seats of
    /// others by one: the part is asked of those next to the one that is to
    /// keep it, and it counts only if a piece of `own`, which the asker
    /// trusts, vouches for it.
    pub(super) async fn share(
        &self,
        shards: &impl Shards,
        own: &Gathered,
        part: Part,
    ) -> Option<Share> {
        let name = own.name();
        let is_committee = matches!(self.among, Among::Committee(_));
        let may_have = |had: Part| match (had, part) {
            (Part::Whole, _) => true,
            (Part::Piece(code, at), Part::Piece(other, index)) if is_committee => {
                code == other
                    && at.get().abs_diff(index.get()) == 1
                    && own.short(part) < usize::from(code.data())
            }
            (had, part) => had == part,
        };
        let is_it = |share: &Share| {
            share.part() == part && share.chunk() == name && (!is_committee || own.vouches(share))
        };
        let asked = self.turned(name).into_iter();
        for (node, _) in asked.filter(|(_, had)| may_have(*had)) {
            let give = Sharing::Give(name, part);
            let Some(Reply::Shares(given)) = self.among.ask(shards, node, give).await else {
                continue;
            };
            if let Some(share) = given.into_iter().find(is_it) {
                return Some(share);
            }
        }
        None
    }

    /// Whether each keeps a piece that it cut itself, as a member of a
    /// committee trusts no other's.
    pub(super) fn cut_their_own(&self) -> bool {
        matches!(
            (self.among, self.kind()),
            (Among::Committee(_), Part::Piece(..))
        )
    }

    /// What each is handed of `chunk`, to keep its part of it. Of a
    /// committee, that is the whole: a member trusts only a piece that it
    /// cut itself.
    fn handed(&self, chunk: &Chunk) -> Vec<Share> {
        match self.among {
            Among::Committee(_) => Share::of(chunk, iter::repeat_n(Part::Whole, self.seats.len())),
            Among::Replicas(_) | Among::Keepers(_) => {
                Share::of(chunk, self.seats.iter().map(|(_, part)| *part))
            }
        }
    }

    /// Hands each what it takes to keep its part of `chunk`, until enough
    /// hold it for the chunk to outlast that `lost` of them are lost. The
    /// rest are seen to behind the caller, where the client can do so.
    ///
    /// # Errors
    ///
    /// [`Error::Unheld`] when fewer do.
    pub(super) async fn hold<S: Shards>(
        &self,
        shards: &S,
        chunk: &Chunk,
        lost: usize,
    ) -> Result<(), Error> {
        self.hand(shards, chunk, self.outlasting(lost)).await
    }

    /// Hands each what it takes to keep its part of `chunk`, until `needed`
    /// hold it, as [`Seats::hold`] does.
    async fn hand<S: Shards>(&self, shards: &S, chunk: &Chunk, needed: usize) -> Result<(), Error> {
        let (among, name) = (self.among, chunk.name());
        let asks = self.seats.iter().zip(self.handed(chunk));
        let asks = asks.map(|((node, _), share)| (*node, Sharing::Hold(share)));
        let Some(untold) = shards.untold().filter(|_| shards.shared().is_some()) else {
            let mut asked: FuturesUnordered<_> = asks
                .map(|(node, hold)| among.ask(shards, node, hold))
                .collect();
            return held(&mut asked, name, needed).await;
        };
        let mut asked: FuturesUnordered<_> = asks
            .filter_map(|(node, hold)| Some((shards.shared()?, node, hold)))
            .map(|(shards, node, hold)| async move { among.ask(&shards, node, hold).await })
            .collect();
        held(&mut asked, name, needed).await?;
        if !asked.is_empty() {
            let rest = asked.for_each(|_| async {});
            // What its runtime does not run is made up for by mending.
            let _unrun = untold.apart(Box::pin(rest));
        }
        Ok(())
    }

    /// Asks them for their parts, adding these to `gathered`, until they
    /// make the chunk: as many at once as may do, and one more for each that
    /// fails, or whose piece does not go with the others, or when none
    /// answers soon. The chunk, and those that said that
    /// they lack their part.
    pub(super) async fn gather(
        &self,
        shards: &impl Shards,
        gathered: &mut Gathered,
    ) -> (Option<Chunk>, Lacking) {
        let name = gathered.name();
        let turned = self.turned(name);
        let mut left = turned.iter();
        let mut asked = FuturesUnordered::new();
        let mut lacking = Vec::new();
        let mut late = 0_usize;
        let found = loop {
            let needed = gathered.short(self.kind()).saturating_add(late);
            let more = needed.saturating_sub(asked.len());
            asked.extend(left.by_ref().take(more).map(|(node, part)| async {
                let give = Sharing::Give(name, *part);
                ((*node, *part), self.among.ask(shards, *node, give).await)
            }));
            let patience = pin!(async {
                match left.as_slice() {
                    // No one else is left to ask.
                    [] => pending().await,
                    _ => shards.pause(PATIENCE).await,
                }
            });
            let answer = match select(asked.next(), patience).await {
                Either::Left((answer, _)) => answer,
                Either::Right(((), _)) => {
                    late = late.saturating_add(1);
                    continue;
                }
            };
            let Some((seat, reply)) = answer else {
                break None;
            };
            let Some(Reply::Shares(given)) = reply else {
                continue;
            };
            let is_its = |share: &Share| share.part() == seat.1 && share.chunk() == name;
            let Some(share) = given.into_iter().find(is_its) else {
                lacking.push(seat);
                continue;
            };
            if let Some(chunk) = gathered.add(share) {
                break Some(chunk);
            }
        };
        drop(asked);
        (found, self.of_them(lacking))
    }

    /// Those that lack their part of the chunk named `name`, once each of
    /// the others said that it has its own.
    ///
    /// # Errors
    ///
    /// [`Error::Unanswered`] when one did not say.
    pub(super) async fn lacking(
        &self,
        shards: &impl Shards,
        name: ChunkName,
    ) -> Result<Lacking, Error> {
        let asks = self.seats.iter().map(|(node, part)| {
            let affirm = Sharing::Affirm(name, *part);
            self.among.ask(shards, *node, affirm)
        });
        let mut lacking = Vec::new();
        for (seat, said) in self.seats.iter().zip(join_all(asks).await) {
            match said {
                Some(Reply::Held(held)) if held == name => {}
                Some(Reply::Shares(_)) => lacking.push(*seat),
                Some(_) | None => return Err(Error::Unanswered),
            }
        }
        Ok(self.of_them(lacking))
    }

    /// `seats` of them, as those that lack their part.
    const fn of_them(&self, seats: Vec<(NodeId, Part)>) -> Lacking {
        Lacking(Self {
            among: self.among,
            seats,
        })
    }

    /// The seats in the order they are asked for the chunk named `name`.
    /// Where each keeps the whole, each is the first for some chunks, so
    /// that they share the reads out. Where each keeps a piece, the first
    /// are those whose pieces are the chunk's own bytes, and which nodes
    /// they are differs from group to group.
    fn turned(&self, name: ChunkName) -> Vec<(NodeId, Part)> {
        let mut turned = self.seats.clone();
        let [first, ..] = name.as_bytes();
        let start = usize::from(*first).checked_rem(turned.len());
        if let Some(start) = start.filter(|_| self.kind() == Part::Whole) {
            turned.rotate_left(start);
        }
        turned
    }
}

/// Those that are to keep a chunk and said that they lack their part of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Lacking(Seats);

impl Lacking {
    /// Whether each has its part.
    pub(super) const fn is_empty(&self) -> bool {
        self.0.seats.is_empty()
    }

    /// The error that these lack their part.
    pub(super) const fn unheld(&self, of: &Seats) -> Error {
        let (lacking, needed) = (self.0.seats.len(), of.seats.len());
        let held = needed.saturating_sub(lacking);
        Error::Unheld { held, needed }
    }

    /// Hands each its part of `chunk`.
    pub(super) async fn hand(&self, shards: &impl Shards, chunk: &Chunk) -> Result<(), Error> {
        self.0.hand(shards, chunk, self.0.seats.len()).await
    }
}

/// The code of the pieces that a committee of `members` keeps: `None` when it
/// has too few to outlast a liar, or more than a code has pieces.
fn code_of(members: usize) -> Option<Code> {
    let tolerance = Tolerance::of(members).filter(|tolerance| tolerance.faults() > 0)?;
    let spare = tolerance.faults().saturating_add(1);
    let data = members.checked_sub(spare)?;
    Code::new(data.try_into().ok()?, spare.try_into().ok()?)
}

/// Waits until `needed` of `replies` say that they hold what they were
/// handed of the chunk named `name`.
async fn held(
    replies: &mut (impl Stream<Item = Option<Reply>> + Unpin),
    name: ChunkName,
    needed: usize,
) -> Result<(), Error> {
    let mut held = 0_usize;
    while held < needed {
        let Some(reply) = replies.next().await else {
            return Err(Error::Unheld { held, needed });
        };
        if matches!(reply, Some(Reply::Held(holds)) if holds == name) {
            held = held.saturating_add(1);
        }
    }
    Ok(())
}
