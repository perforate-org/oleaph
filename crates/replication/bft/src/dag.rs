//! The blocks of the consensus on an uncertified DAG, and what they
//! decide: the model `specs/dag/dag.qnt` in code.
//!
//! Every member makes one block a [`Round`] at most, which refers to
//! earlier blocks: to its own last, and to those of others no further
//! under it than the [`Depth`], above its floor. What lies under the
//! floor of every leader block that reaches it is committed by none, so
//! that a member need keep no block for ever. A member takes a block in
//! without its author's last only if that is under the block's floor and
//! earlier than the last leader block the member committed: the slots it
//! has yet to decide are no earlier, and what decides them reaches no
//! further down. Each round has leader
//! [`Slot`]s, whose members the [`Rota`] names. A block of the round after a slot votes for the slot's block it
//! refers to, or to skip the slot if it refers to none, and a block two
//! rounds after makes a [`Claim`] of what its author's DAG shows of the
//! slot. A [`Dag`] takes a block in once it holds what the block refers
//! to and has checked its claims. A [`Decider`] reads off it what the
//! slots are decided as, in order: on the fast path, on a quorum's
//! claims, or by a committed leader block of a later round, the anchor.
//! A [`Proposer`] makes its holder's next block. A [`Block`] is what
//! travels: a [`BlockHeader`], always as long, that its author signs.
//! A block carries commands only while few of its author's wait for
//! the leaders to sweep them up, as the [`Quota`] has it.
//!
//! Nothing here sends or keeps time: the replica that will run on
//! these rules is built on them, and runs of the model replay against
//! them.

mod core;
mod decide;
mod ledger;
mod member;
mod past;
mod picture;
mod quota;
mod rota;
mod sync;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use oleaph_consensus::{NodeId, Tolerance};

pub use self::core::{
    Cadence, Closing, Config, Core, Event, Handover, Journal, Kept, Making, Nonce, Onward,
    Patience, Presence, Proposer, Standing, Stay, Step, Unfit, Wait, Words,
};
pub use self::decide::{Decider, Decision};
pub use self::ledger::{Base, Ledger, Scores, Shelf, Subdag, Turns, stamp};
pub use self::member::{
    Applying, Attesting, Consent, Course, Done, Foreseen, Handout, Hears, Holding, Host, Keyring,
    Member, OWN_TURNS, Parting, Ran, Replica, Restart, Settling, Told, Track, Txn, Voter,
};
pub use self::past::{Lineage, Passed, Recollection, Replay, Rewind, Stretch, Trailed, Unfounded};
pub use self::picture::{Inventory, Picture};
pub use self::quota::Quota;
use self::quota::{Load, Tally};
pub use self::rota::Rota;
pub use self::sync::{
    AUTHORS, BURST, CHECKED_FOR, Message, Reach, Reply, Stated, Supply, Waits, answer, asks,
};
pub use crate::committee::Weight;
pub use crate::header::{BlockId, Cited, Claim, Depth, Header, Round, Slot};
pub use crate::vertex::attest::Certificate;
pub use crate::vertex::{
    Applied, Attested, Batch, Block, BlockHeader, Carried, Claims, Command, Given, HEADER_LEN,
    Lane, Laned, Lean, NoParcel, Origin, Parcel, Payload, Post, Section, TooLong, Unsound, Vertex,
};
use crate::view::Rank;

/// How many rounds a member lets go of at once: while it does, some
/// microseconds for each block, it takes no part in the consensus.
const AT_ONCE: usize = 32;

/// Why a [`Dag`] does not take a block in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    /// A block of round 0: those are the DAG's first, which no member
    /// makes.
    #[error("a block of round 0")]
    Unfounded,
    /// It refers to a block the DAG does not hold.
    #[error("it refers to a block this DAG does not hold")]
    Unknown(BlockId),
    /// It refers to a block of its round or a later one.
    #[error("it refers to a block that is not of an earlier round")]
    NotEarlier(BlockId),
    /// It refers to two blocks of one author and round.
    #[error("it refers to two blocks of {0} of one round")]
    Twice(NodeId),
    /// It refers to no block of its author.
    #[error("it refers to no block of its author")]
    Unrooted,
    /// It refers to a block as of another round or author than the
    /// block's.
    #[error("it refers to a block as of another round or author than its")]
    Misplaced(BlockId),
    /// It refers to a block of another member under its floor.
    #[error("it refers to a block of another member under its floor")]
    Deep(BlockId),
    /// It is of a round the DAG's holder keeps no blocks of any more:
    /// two floors under the last leader block it committed. No leader
    /// block it has yet to commit takes the block.
    #[error("it is of a round this DAG keeps no blocks of")]
    Gone,
    /// It carries commands, and does not come after its author's block
    /// of the round before: its author starts again with it.
    #[error("it carries commands and does not come after its author's block of the round before")]
    Laden,
    /// It leads no slot, and refers to a block that is neither its
    /// author's nor a leader's of the round before.
    #[error("it leads no slot and refers past the leaders of the round before")]
    Stray(BlockId),
    /// It leads a slot, and refers to blocks of the round before of fewer
    /// members than a quorum.
    #[error(
        "it leads a slot and refers to the round before of {have} members where {need} are needed"
    )]
    Thin {
        /// The members whose blocks of the round before it refers to.
        have: usize,
        /// A quorum.
        need: usize,
    },
    /// The DAG holds blocks of the round before of fewer members than a
    /// quorum.
    #[error("this DAG holds the round before of {have} members where {need} are needed")]
    Early {
        /// The members whose blocks of the round before the DAG holds.
        have: usize,
        /// A quorum.
        need: usize,
    },
    /// It claims of a slot what the DAG does not show.
    #[error("it claims of {0:?} what this DAG does not show")]
    Unshown(Slot),
    /// It carries commands, when too many of its author's wait for a
    /// leader block that commits to reach them.
    #[error("it carries commands when too many of its author's wait")]
    Overdrawn,
    /// It claims of a rank the rounds do not have, or before round 3.
    #[error("it claims of a slot that is none")]
    NoSlot(Rank),
}

/// The blocks a member holds, each with what it refers to and claims.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dag {
    blocks: BTreeMap<BlockId, Header>,
    /// The blocks of each round by author: more than one of an author
    /// that equivocates.
    rounds: BTreeMap<Round, BTreeMap<NodeId, BTreeSet<BlockId>>>,
    /// What each block's author had made and seen swept up, as of it.
    tallies: BTreeMap<BlockId, Tally>,
    /// How many of a member's commands may wait at once.
    quota: Quota,
    /// How far under a block its floor is.
    depth: Depth,
    /// The round of the last leader block its holder committed.
    committed: Round,
}

/// The blocks a rule looks at: the whole DAG, or an anchor's history.
#[derive(Debug, Clone, Copy)]
enum Scope<'a> {
    All,
    Within(&'a BTreeSet<BlockId>),
}

impl Scope<'_> {
    fn holds(self, id: BlockId) -> bool {
        match self {
            Self::All => true,
            Self::Within(blocks) => blocks.contains(&id),
        }
    }
}

impl Dag {
    /// The DAG of the blocks `first`, of round 0, one for each member.
    #[must_use]
    pub fn founded(first: impl IntoIterator<Item = (BlockId, NodeId)>) -> Self {
        let mut dag = Self {
            blocks: BTreeMap::new(),
            rounds: BTreeMap::new(),
            tallies: BTreeMap::new(),
            quota: Quota::default(),
            depth: Depth::default(),
            committed: Round::FIRST,
        };
        for (id, author) in first {
            dag.put(id, Header::first(author), Tally::FIRST);
        }
        dag
    }

    /// The same DAG, whose members' commands may wait as `quota` has
    /// it.
    #[must_use]
    pub const fn within(mut self, quota: Quota) -> Self {
        self.quota = quota;
        self
    }

    /// The same DAG, whose blocks have their floors `depth` under them.
    #[must_use]
    pub const fn reaching(mut self, depth: Depth) -> Self {
        self.depth = depth;
        self
    }

    /// How far under a block its floor is.
    #[must_use]
    pub const fn depth(&self) -> Depth {
        self.depth
    }

    /// Notes that its holder committed a leader block of `round`: it
    /// decides the slots of no earlier round again.
    pub fn commit(&mut self, round: Round) {
        self.committed = self.committed.max(round);
    }

    /// Whether the DAG takes a block with `header` in only once it
    /// holds `cited`, which the block refers to: one above the block's
    /// floor, or no earlier than the last leader block its holder
    /// committed, and in either case of a round its holder keeps blocks
    /// of ([`Self::keeps`]).
    ///
    /// A leader block decides a slot by the votes it reaches, through
    /// the blocks between and each author's after its last. Were one of
    /// those left out, the votes that committed a block for one member
    /// would be out of the leader block's reach for another, which
    /// would skip the slot. The slots yet to decide are of the round of
    /// the last leader block committed and later: under that, nothing
    /// is looked for.
    #[must_use]
    pub fn needs(&self, header: &Header, cited: Cited) -> bool {
        self.keeps(cited.round())
            && (self.depth.reaches(header.round(), cited.round())
                || cited.round() >= self.committed)
    }

    /// Whether the DAG's holder keeps the blocks of `round`: those above
    /// two floors under the last leader block it committed.
    #[must_use]
    pub const fn keeps(&self, round: Round) -> bool {
        self.depth.keeps(self.committed, round)
    }

    /// The round of the last leader block its holder committed: 0 before
    /// the first.
    #[must_use]
    pub const fn committed(&self) -> Round {
        self.committed
    }

    /// The first round the DAG's holder keeps blocks of
    /// ([`Self::keeps`]).
    #[must_use]
    pub const fn first_kept(&self) -> Round {
        self.depth.first_kept(self.committed)
    }

    /// Lets go of the blocks of the rounds that a holder which
    /// committed a leader block of `committed` keeps none of
    /// ([`Depth::keeps`]), all but `own`, its holder's last, which its
    /// next comes after: those it lets go.
    ///
    /// It lets go of the earliest 32 rounds at most, as whoever
    /// calls this waits for it, and of more when called again.
    pub fn forget(&mut self, committed: Round, own: BlockId) -> Vec<BlockId> {
        let mut gone = Vec::new();
        let mut kept = None;
        for _ in 0..AT_ONCE {
            let entry = self.rounds.first_entry();
            let Some(old) = entry.filter(|held| !self.depth.keeps(committed, *held.key())) else {
                break;
            };
            let (round, made) = old.remove_entry();
            for (author, ids) in made {
                kept = kept.or_else(|| ids.contains(&own).then_some((round, author)));
                gone.extend(ids.into_iter().filter(|id| *id != own));
            }
        }
        if let Some((round, author)) = kept {
            let held = self.rounds.entry(round).or_default();
            let _own = held.entry(author).or_default().insert(own);
        }
        for id in &gone {
            let _header = self.blocks.remove(id);
            let _tally = self.tallies.remove(id);
        }
        gone
    }

    /// Takes in `id`, its holder's own last block, unchecked: one of a
    /// round its holder keeps no blocks of, which it kept for its next
    /// to come after. It counts as a block its author starts again
    /// with.
    pub fn hold(&mut self, id: BlockId, header: Header) {
        self.put(id, header, Tally::FIRST);
    }

    /// The block `id` as another refers to it, if the DAG holds it.
    #[must_use]
    pub fn cite(&self, id: BlockId) -> Option<Cited> {
        self.blocks.get(&id).map(|header| header.cite(id))
    }

    /// The last round of which the DAG holds blocks of a quorum, as
    /// `tolerance` has it.
    #[must_use]
    pub fn quorate(&self, tolerance: Tolerance) -> Option<Round> {
        let need = tolerance.quorum();
        self.rounds
            .iter()
            .rev()
            .find_map(|(round, of)| (of.len() >= need).then_some(*round))
    }

    /// The last round of which the DAG may take a block in: the one
    /// after the last it holds blocks of, or the first it keeps if
    /// that is later. A block of a later round lacks a quorum's blocks
    /// of the round before it, which the DAG keeps.
    #[must_use]
    pub fn reach(&self) -> Round {
        let first = self.depth.first_kept(self.committed);
        let last = self
            .rounds
            .last_key_value()
            .map_or(Round::FIRST, |(round, _)| *round);
        last.next().unwrap_or(last).max(first)
    }

    /// The block `id`, if the DAG holds it.
    #[must_use]
    pub fn get(&self, id: BlockId) -> Option<&Header> {
        self.blocks.get(&id)
    }

    /// Takes the block `id` in.
    ///
    /// # Errors
    ///
    /// When the block is not one a correct member takes in from this DAG:
    /// see [`Refusal`]. A block it may take in later, once it holds more,
    /// is refused with [`Refusal::Unknown`] or [`Refusal::Early`].
    pub fn insert(
        &mut self,
        id: BlockId,
        header: Header,
        rota: &Rota,
        tolerance: Tolerance,
    ) -> Result<(), Refusal> {
        if self.blocks.contains_key(&id) {
            return Ok(());
        }
        let tally = self.check(&header, rota, tolerance)?;
        self.put(id, header, tally);
        Ok(())
    }

    fn put(&mut self, id: BlockId, header: Header, tally: Tally) {
        let _none = self.tallies.insert(id, tally);
        let _new = self
            .rounds
            .entry(header.round())
            .or_default()
            .entry(header.author())
            .or_default()
            .insert(id);
        let _old = self.blocks.insert(id, header);
    }

    /// Whether a correct member with this DAG takes a block with `header`
    /// in: then what its author has made and seen swept up, as of it.
    fn check(&self, header: &Header, rota: &Rota, tolerance: Tolerance) -> Result<Tally, Refusal> {
        let Some(before) = header.round().before() else {
            return Err(Refusal::Unfounded);
        };
        if !self.keeps(header.round()) {
            return Err(Refusal::Gone);
        }
        let leads = rota.leads(header.author(), header.round());
        let mut seen = BTreeSet::new();
        let mut founded = false;
        let mut rooted = false;
        let mut swept = BTreeSet::new();
        for cited in header.cited() {
            let id = cited.id();
            if cited.round() >= header.round() {
                return Err(Refusal::NotEarlier(id));
            }
            let own = cited.author() == header.author();
            self.placed(header, cited)?;
            if !seen.insert((cited.author(), cited.round())) {
                return Err(Refusal::Twice(cited.author()));
            }
            founded |= own;
            if cited.round() == before {
                rooted |= own;
                let _new = swept.insert(cited.author());
            }
            let votes = cited.round() == before && rota.leads(cited.author(), before);
            if !(leads || own || votes) {
                return Err(Refusal::Stray(id));
            }
        }
        if !founded {
            return Err(Refusal::Unrooted);
        }
        if !rooted && header.load().is_some() {
            return Err(Refusal::Laden);
        }
        let need = tolerance.quorum();
        if leads && before != Round::FIRST && swept.len() < need {
            return Err(Refusal::Thin {
                have: swept.len(),
                need,
            });
        }
        // Of the rounds it keeps no blocks of it asks nothing: not the
        // blocks of the round before, nor those that would show a
        // claim, which is of a slot long decided.
        let have = self.authors_of(before);
        if before != Round::FIRST && self.keeps(before) && have < need {
            return Err(Refusal::Early { have, need });
        }
        if before.before().is_some_and(|slot| self.keeps(slot)) {
            self.check_claims(header, rota, tolerance)?;
        }
        self.afforded(header)
    }

    /// Whether `cited`, which a block with `header` refers to, lies where
    /// the DAG needs it: the author's own if under the block's floor,
    /// and held as the block refers to it if the DAG needs it
    /// ([`Self::needs`]).
    fn placed(&self, header: &Header, cited: Cited) -> Result<(), Refusal> {
        let id = cited.id();
        let own = cited.author() == header.author();
        if !own && !self.depth.reaches(header.round(), cited.round()) {
            return Err(Refusal::Deep(id));
        }
        if !self.needs(header, cited) {
            return Ok(());
        }
        let held = self.blocks.get(&id).ok_or(Refusal::Unknown(id))?;
        (held.cite(id) == cited)
            .then_some(())
            .ok_or(Refusal::Misplaced(id))
    }

    /// What the author of a block with `header` has made and seen swept
    /// up, as of the block, if the block may carry what it does.
    fn afforded(&self, header: &Header) -> Result<Tally, Refusal> {
        let tally = self.tally(header);
        header.load().map_or(Ok(tally), |bytes| {
            tally.carry(bytes, self.quota).ok_or(Refusal::Overdrawn)
        })
    }

    /// How many bytes of commands a block with `header` may carry, which
    /// the DAG takes in without: none while too many of its author's
    /// wait.
    #[must_use]
    pub fn room(&self, header: &Header) -> u64 {
        self.room_within(header, self.quota)
    }

    /// The same, for commands that leave room for what the block's author
    /// has to offer as well ([`Quota::sparing`]).
    #[must_use]
    pub(super) fn spare_room(&self, header: &Header) -> u64 {
        self.room_within(header, self.quota.sparing())
    }

    /// The same, were its author's commands to wait within `quota`.
    fn room_within(&self, header: &Header, quota: Quota) -> u64 {
        let before = header.round().before();
        let rooted = header
            .cited()
            .any(|to| to.author() == header.author() && Some(to.round()) == before);
        // A block its author starts again with carries none.
        rooted
            .then(|| self.tally(header).room(quota))
            .flatten()
            .unwrap_or(0)
    }

    /// What the author of a block with `header` has made and seen swept
    /// up, before what the block carries.
    ///
    /// A leader block the block claims committed sweeps up the author's
    /// blocks as far as the one it refers to, if that one is among those
    /// the block comes after: an author that makes two blocks of a round
    /// is not let off the commands of the one for the other.
    fn tally(&self, header: &Header) -> Tally {
        let before = header.round().before();
        let own = header
            .cited()
            .find(|to| to.author() == header.author() && Some(to.round()) == before);
        // A block its author starts again with counts anew.
        let Some(own) = own.map(Cited::id) else {
            return Tally::FIRST;
        };
        let last = self.tallies.get(&own).copied().unwrap_or(Tally::FIRST);
        let mut tally = last.after(own);
        // A block under the floor waits no more: no leader block will
        // commit it, and its author puts its commands in a later one.
        if let Some((round, made)) = self.sunk(header, own, tally.free()) {
            tally.sweep(round, made);
        }
        let swept = header
            .claims()
            .filter_map(|(_, claim)| match claim {
                Claim::Commit(leader) => self.blocks.get(&leader),
                Claim::Skip => None,
            })
            .flat_map(Header::cited);
        for of in swept {
            let to = of.id();
            let made = self.tallies.get(&to).map(|as_of| as_of.made());
            if let Some(made) = made
                && of.author() == header.author()
                && self.leads_to(own, of.round(), to)
            {
                tally.sweep(of.round(), made);
            }
        }
        tally
    }

    /// The last of the blocks that a block with `header` comes after,
    /// from `own` down, each after its author's one before, that is
    /// under the block's floor or of a round the DAG keeps no blocks
    /// of: its round, and the commands of its author's blocks up to it.
    ///
    /// None is looked for before the round `free`, up to which they were
    /// swept up already: there are as many rounds to the floor as a
    /// leader block's reach, and few that wait to commit.
    fn sunk(&self, header: &Header, own: BlockId, free: Round) -> Option<(Round, Load)> {
        let mut at = own;
        loop {
            let round = self.blocks.get(&at)?.round();
            if round.lt(&free) {
                return None;
            }
            let tally = self.tallies.get(&at)?;
            if !(self.depth.reaches(header.round(), round) && self.keeps(round)) {
                return Some((round, tally.made()));
            }
            at = tally.own()?;
        }
    }

    /// Whether `block` is `last` or its author's block of `round` that
    /// `last` comes after, each block after its author's one before.
    fn leads_to(&self, last: BlockId, round: Round, block: BlockId) -> bool {
        let mut at = Some(last);
        while let Some(id) = at {
            let later = self.blocks.get(&id).is_some_and(|of| of.round() > round);
            if !later {
                return id == block;
            }
            at = self.tallies.get(&id).and_then(|tally| tally.own());
        }
        false
    }

    fn check_claims(
        &self,
        header: &Header,
        rota: &Rota,
        tolerance: Tolerance,
    ) -> Result<(), Refusal> {
        for (rank, claim) in header.claims() {
            let slot = header
                .round()
                .before()
                .and_then(Round::before)
                .filter(|round| *round != Round::FIRST && rota.has(rank))
                .map(|round| Slot::new(round, rank))
                .ok_or(Refusal::NoSlot(rank))?;
            let shown = match claim {
                Claim::Commit(block) => {
                    self.in_slot(block, slot, rota) && self.backed(block, tolerance)
                }
                Claim::Skip => self.passed(slot, rota, tolerance),
            };
            if !shown {
                return Err(Refusal::Unshown(slot));
            }
        }
        Ok(())
    }

    /// The blocks of `round`, by their authors.
    fn held(&self, round: Round) -> impl Iterator<Item = (NodeId, &BTreeSet<BlockId>)> {
        self.rounds
            .get(&round)
            .into_iter()
            .flatten()
            .map(|(author, ids)| (*author, ids))
    }

    /// The blocks of the rounds before `round` that are above the floor of
    /// a block of it, by their authors, the last round's first.
    fn under(&self, round: Round) -> impl Iterator<Item = (NodeId, &BTreeSet<BlockId>)> {
        self.rounds
            .range(..round)
            .rev()
            .take_while(move |(under, _)| self.depth.reaches(round, **under))
            .flat_map(|(_, of)| of)
            .map(|(author, ids)| (*author, ids))
    }

    /// The members with a block of `round`.
    fn authors_of(&self, round: Round) -> usize {
        self.rounds.get(&round).map_or(0, BTreeMap::len)
    }

    /// The blocks of `round` in `scope`, with their authors.
    fn of_round<'a>(
        &'a self,
        round: Round,
        scope: Scope<'a>,
    ) -> impl Iterator<Item = (NodeId, BlockId, &'a Header)> + 'a {
        self.rounds
            .get(&round)
            .into_iter()
            .flatten()
            .flat_map(|(author, ids)| ids.iter().map(move |id| (*author, *id)))
            .filter(move |(_, id)| scope.holds(*id))
            .filter_map(|(author, id)| self.blocks.get(&id).map(|header| (author, id, header)))
    }

    /// Whether `block` is of the leader of `slot`, in its round.
    fn in_slot(&self, block: BlockId, slot: Slot, rota: &Rota) -> bool {
        self.blocks.get(&block).is_some_and(|header| {
            header.round() == slot.round() && rota.leader(slot) == Some(header.author())
        })
    }

    /// The blocks of `slot` in `scope`.
    fn candidates(&self, slot: Slot, rota: &Rota, scope: Scope<'_>) -> BTreeSet<BlockId> {
        let Some(leader) = rota.leader(slot) else {
            return BTreeSet::new();
        };
        self.of_round(slot.round(), scope)
            .filter(|(author, ..)| *author == leader)
            .map(|(_, id, _)| id)
            .collect()
    }

    /// The members with a block in `scope`, of the round after `round`,
    /// that `votes` holds of.
    fn voters(
        &self,
        round: Round,
        scope: Scope<'_>,
        votes: impl Fn(&Header) -> bool,
    ) -> BTreeSet<NodeId> {
        round
            .next()
            .into_iter()
            .flat_map(|after| self.of_round(after, scope))
            .filter(|(.., header)| votes(header))
            .map(|(author, ..)| author)
            .collect()
    }

    /// The members whose blocks in `scope` vote for `block`.
    fn supporters(&self, block: BlockId, scope: Scope<'_>) -> BTreeSet<NodeId> {
        self.blocks
            .get(&block)
            .map_or_else(BTreeSet::new, |header| {
                self.voters(header.round(), scope, |vote| vote.refers_to(block))
            })
    }

    /// The members whose blocks in `scope` show that they do not vote
    /// for `block`: one of the round after `block`'s that does not, or a
    /// later one that passes over that round.
    fn opponents(&self, block: BlockId, scope: Scope<'_>) -> BTreeSet<NodeId> {
        let Some(header) = self.blocks.get(&block) else {
            return BTreeSet::new();
        };
        let mut against = self.voters(header.round(), scope, |vote| !vote.refers_to(block));
        against.extend(self.passers(header.round(), scope));
        against
    }

    /// The members with a block in `scope` that starts again past the
    /// round after `round`: it comes after none of its author's later
    /// than `round`, so its author made none in the round between, and
    /// will make none.
    fn passers(&self, round: Round, scope: Scope<'_>) -> BTreeSet<NodeId> {
        let after = round.next().map_or(Bound::Unbounded, Bound::Excluded);
        self.rounds
            .range((after, Bound::Unbounded))
            .flat_map(|(later, _)| self.of_round(*later, scope))
            .filter(|(author, _, header)| {
                header
                    .cited()
                    .filter(|own| own.author() == *author)
                    .all(|own| own.round() <= round)
            })
            .map(|(author, ..)| author)
            .collect()
    }

    /// The members with a block that votes to skip `slot`.
    fn skippers(&self, slot: Slot, rota: &Rota) -> BTreeSet<NodeId> {
        self.voters(slot.round(), Scope::All, |vote| {
            !vote.refs().any(|to| self.in_slot(to, slot, rota))
        })
    }

    /// The members with a block in `scope`, two rounds after `slot`,
    /// that claims `claim` of it.
    fn claimers(&self, slot: Slot, claim: Claim, scope: Scope<'_>) -> BTreeSet<NodeId> {
        slot.round()
            .next()
            .and_then(Round::next)
            .into_iter()
            .flat_map(|round| self.of_round(round, scope))
            .filter(|(.., header)| header.claim(slot.rank()) == Some(claim))
            .map(|(author, ..)| author)
            .collect()
    }

    /// Whether a quorum's blocks vote for `block`.
    fn backed(&self, block: BlockId, tolerance: Tolerance) -> bool {
        self.supporters(block, Scope::All).len() >= tolerance.quorum()
    }

    /// Whether a quorum's blocks vote to skip `slot`.
    fn passed(&self, slot: Slot, rota: &Rota, tolerance: Tolerance) -> bool {
        self.skippers(slot, rota).len() >= tolerance.quorum()
    }

    /// What this DAG shows of `slot`: the claim its holder's block makes
    /// two rounds on, or `None` for none.
    #[must_use]
    pub fn shown(&self, slot: Slot, rota: &Rota, tolerance: Tolerance) -> Option<Claim> {
        self.candidates(slot, rota, Scope::All)
            .into_iter()
            .find(|block| self.backed(*block, tolerance))
            .map(Claim::Commit)
            .or_else(|| self.passed(slot, rota, tolerance).then_some(Claim::Skip))
    }

    /// `block` and every block it reaches through references to blocks
    /// that `within` holds.
    ///
    /// A block refers only to blocks of earlier rounds, and where a
    /// reference says its block lies is checked as the block comes in:
    /// a walk that leaves out the blocks under a round, or those a
    /// sub-DAG took with all they reach, misses none above them, and
    /// does not cross the whole DAG each time.
    fn history(&self, block: BlockId, within: impl Fn(Cited) -> bool) -> BTreeSet<BlockId> {
        let mut reached = BTreeSet::from([block]);
        let mut front = vec![block];
        while let Some(id) = front.pop() {
            let refs = self.blocks.get(&id).into_iter().flat_map(Header::cited);
            let further = refs.filter(|to| within(*to) && reached.insert(to.id()));
            front.extend(further.map(Cited::id));
        }
        reached
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod trace;
