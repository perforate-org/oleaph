//! One member of an [`Assembly`](super::Assembly), with what its node
//! keeps for it.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use oleaph_bft::dag::{
    Applied, Attested, Base, Block, BlockId, Carried, Certificate, Config, Core, Event, Message,
    Parcel, Reach, Round, Slot, Step, Waits,
};
use oleaph_bft::{Height, Time, Vouchers};
use oleaph_consensus::NodeId;
use oleaph_crypto::merkle::Digest;

use super::Discord;
use super::record::{self, Record};

/// Whether a member follows the rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Conduct {
    Honest,
    TwoFaced,
}

/// A member, or one face of a member with two.
#[derive(Debug)]
pub(super) struct Seat {
    core: Core,
    config: Config,
    conduct: Conduct,
    /// The members its blocks go to.
    audience: BTreeSet<NodeId>,
    /// What it knows each of them to hold: lost with the power.
    reach: Reach,
    /// Where it starts again, as its disk has it: where the committee
    /// did, until its node holds a later state and it lets old blocks
    /// go.
    base: Option<Base>,
    /// The blocks on its disk.
    kept: Vec<Block>,
    /// The blocks of the sub-DAGs it committed, as its node read them
    /// to run their commands.
    ran: BTreeMap<BlockId, Block>,
    /// The parcels on its disk: those the blocks there name.
    parcels: BTreeMap<Carried, Parcel>,
    /// The blocks it took in since its last own, which it writes down
    /// with its next: lost with the power.
    loose: Vec<Block>,
    /// The blocks it was sent or made since it started, kept or not.
    seen: BTreeSet<BlockId>,
    /// Its last own block.
    last: Option<Block>,
    /// The block it made of each round, whatever it remembers.
    made: BTreeMap<Round, BlockId>,
    /// The blocks it lacks.
    wanted: BTreeSet<BlockId>,
    /// The members it lacks blocks of, of a round: those that show what
    /// a block of theirs claims.
    unshown: BTreeSet<(NodeId, Round)>,
    /// The parcels it lacks, each with the author of a block that names
    /// it.
    lacking: BTreeSet<(NodeId, Carried)>,
    /// The round it waits for the leaders of, and until when.
    timer: Option<(Round, u64)>,
    /// The rounds it was sent a block of and may lack others of.
    waits: Waits,
    /// How many slots it has given the decisions of since it started.
    given: usize,
    /// How many sub-DAGs it has committed since it started.
    committed: usize,
    /// The ledger it has applied and not told its member of yet: its
    /// node runs the commands apart from the consensus.
    due: Option<Applied>,
    /// The committee, whose members' word certifies a ledger.
    vouchers: Vouchers,
    /// The height of the highest ledger it got a certificate of.
    certified: Option<Height>,
}

impl Seat {
    /// The member of `config`, whose blocks go to `audience`, the others.
    pub(super) fn new(config: Config, audience: BTreeSet<NodeId>, vouchers: Vouchers) -> Self {
        Self {
            core: Core::new(config.clone()),
            config,
            conduct: Conduct::Honest,
            audience,
            reach: Reach::default(),
            base: None,
            kept: Vec::new(),
            ran: BTreeMap::new(),
            parcels: BTreeMap::new(),
            loose: Vec::new(),
            seen: BTreeSet::new(),
            last: None,
            made: BTreeMap::new(),
            wanted: BTreeSet::new(),
            unshown: BTreeSet::new(),
            lacking: BTreeSet::new(),
            timer: None,
            waits: Waits::default(),
            given: 0,
            committed: 0,
            due: None,
            vouchers,
            certified: None,
        }
    }

    /// Makes the member two in one, and returns the second: each makes
    /// its own blocks, this one shows them to every other of the members
    /// it sent to and the second to the rest.
    pub(super) fn split(&mut self) -> Self {
        let (one, other): (Vec<_>, Vec<_>) = self
            .audience
            .iter()
            .copied()
            .enumerate()
            .partition(|(place, _)| place.is_multiple_of(2));
        let faces = |half: Vec<(usize, NodeId)>| half.into_iter().map(|(_, to)| to).collect();
        self.conduct = Conduct::TwoFaced;
        self.audience = faces(one);
        let mut face = Self::new(self.config.clone(), faces(other), self.vouchers.clone());
        face.conduct = Conduct::TwoFaced;
        // It says it applied a ledger the first does not: its blocks are
        // others from the first on.
        let applied = Applied::new(Height::new(1), Digest::new([1; 32]));
        let _step = face
            .core
            .handle(Event::Applied(Attested::new(applied, applied)));
        face
    }

    /// The member.
    pub(super) const fn node(&self) -> NodeId {
        self.core.node()
    }

    /// The height of the highest ledger it got a certificate of.
    pub(super) const fn certified(&self) -> Option<Height> {
        self.certified
    }

    /// The block named `id`, where it holds it, or its node read it
    /// when the member committed it and has let it go since.
    pub(super) fn holds(&self, id: BlockId) -> Option<&Block> {
        self.core.block(id).or_else(|| self.ran.get(&id))
    }

    /// The round of its last block.
    pub(super) fn round(&self) -> Round {
        self.core.round()
    }

    /// How many blocks of `round` it holds.
    pub(super) fn count(&self, round: Round) -> usize {
        self.core.of(round).count()
    }

    /// How many slots it has given the decisions of since it started.
    pub(super) const fn given(&self) -> usize {
        self.given
    }

    /// The messages that show `block`, which it holds, to each member
    /// its blocks go to: the block with what it reaches that the member
    /// is not known to hold, after the parcel the block names.
    pub(super) fn shows(&mut self, block: &Block) -> Vec<(NodeId, Message)> {
        let name = block.header().id();
        let apart = Message::parcel(&self.core, block);
        let mut shown = Vec::new();
        for peer in &self.audience {
            let Some(blocks) = self.reach.show(&self.core, *peer, name) else {
                continue;
            };
            shown.extend(apart.iter().cloned().map(|apart| (*peer, apart)));
            shown.push((*peer, blocks));
        }
        shown
    }

    /// The parcel of `named`, where it holds it.
    pub(super) fn parcel(&self, named: Carried) -> Option<&Parcel> {
        self.core.parcel(named)
    }

    /// What it tells the members its blocks go to now and then: how far
    /// it holds each member's blocks, to be sent what it missed.
    pub(super) fn says(&self) -> (Vec<NodeId>, Message) {
        let audience = self.audience.iter().copied().collect();
        (audience, Message::holds(&self.core))
    }

    /// What it answers `from`, which sent it `asked`.
    pub(super) fn answers(&mut self, from: NodeId, asked: &Message) -> Option<Message> {
        self.reach.answers(&self.core, from, asked)
    }

    /// Where the member that sent it `asked` starts again, if that one
    /// says how far it holds blocks and lacks those this one let go: the
    /// ledger as of the state this one's node holds, which the
    /// committee's word names. A member with two faces has no such word.
    pub(super) fn offers(&self, asked: &Message) -> Option<Base> {
        let Message::Holds(held) = asked else {
            return None;
        };
        let last = held.values().copied().max().unwrap_or(Round::FIRST);
        let honest = matches!(self.conduct, Conduct::Honest);
        self.base.clone().filter(|_| honest && self.core.left(last))
    }

    /// Takes the state another member's node holds, and starts again
    /// at `base`, the ledger as of it, if that is after where it starts
    /// again already: its disk holds that, and the blocks it keeps from
    /// there. Says whether it did. It gives the decisions after `base`,
    /// which `record` has those before.
    pub(super) fn leaps(&mut self, base: &Base, record: &Record) -> bool {
        let given = record.given().iter();
        let ahead = given.filter(|(slot, _)| *slot <= base.slot()).count();
        if ahead <= self.given {
            return false;
        }
        let committed = record.committed().iter();
        self.core.leap(base.clone());
        self.base = Some(base.clone());
        self.kept = self.core.held().cloned().collect();
        self.loose.clear();
        let named = |block: &Block| block.header().payload().apart();
        let named: BTreeSet<Carried> = self.kept.iter().filter_map(named).collect();
        self.parcels.retain(|name, _| named.contains(name));
        self.wanted.clear();
        self.unshown.clear();
        self.lacking.clear();
        self.timer = None;
        self.waits = Waits::default();
        self.given = ahead;
        self.committed = committed
            .filter(|subdag| subdag.slot() <= base.slot())
            .count();
        self.due = None;
        true
    }

    /// What it asks for again: the blocks it lacks, by name, of any
    /// member, and what it asks which member: the blocks of a round it
    /// holds, of one whose block claims what those show, and the parcel
    /// a block names, of the block's author.
    pub(super) fn lacks(&self) -> (Vec<BlockId>, Vec<(NodeId, Message)>) {
        let names = self.wanted.iter().copied().collect();
        let rounds = self.unshown.iter();
        let parcels = self.lacking.iter();
        let asks = rounds
            .map(|(claimer, round)| (*claimer, Message::All(*round)))
            .chain(parcels.map(|(author, named)| (*author, Message::Need(*named))))
            .collect();
        (names, asks)
    }

    /// The round it has waited for the leaders of long enough at `now`,
    /// once.
    pub(super) fn timed_out(&mut self, now: u64) -> Option<Round> {
        self.timer
            .take_if(|(_, until)| now.checked_sub(*until).is_some())
            .map(|(round, _)| round)
    }

    /// What it asks which members at `now`, having waited for blocks
    /// that did not come: again at `next`, should those be lost too.
    pub(super) fn late(&mut self, now: u64, next: u64) -> Vec<(NodeId, Message)> {
        self.waits.late(&self.core, Time::new(now), Time::new(next))
    }

    /// The rounds this face and `other` each made a block of, not the
    /// same one.
    pub(super) fn doubled(&self, other: &Self) -> usize {
        self.made
            .iter()
            .filter(|(round, id)| other.made.get(round).is_some_and(|its| its != *id))
            .count()
    }

    /// Starts again with what is on its disk, and returns how many blocks
    /// it lost: those that came since its last own. It gives the
    /// decisions after where it starts again, which `record` has those
    /// before.
    pub(super) fn restart(&mut self, record: &Record) -> usize {
        let lost = self.loose.len();
        let config = self.config.clone();
        let kept = self.kept.iter().cloned();
        let parcels = self.parcels.values().cloned();
        let from = self.base.as_ref().map(Base::slot);
        self.core = match self.base.clone() {
            Some(base) => Core::resume(config, base, kept, parcels),
            None => Core::recover(config, kept, parcels),
        };
        let before = |slot: Slot| from.is_some_and(|from| slot <= from);
        let given = record.given().iter();
        let committed = record.committed().iter();
        self.loose.clear();
        self.reach = Reach::default();
        self.seen = self.kept.iter().map(|block| block.header().id()).collect();
        self.wanted.clear();
        self.unshown.clear();
        self.lacking.clear();
        self.timer = None;
        self.waits = Waits::default();
        self.given = given.filter(|(slot, _)| before(*slot)).count();
        self.committed = committed.filter(|subdag| before(subdag.slot())).count();
        self.due = None;
        lost
    }

    /// Is sent `block` at `now`: see [`Self::told`].
    pub(super) fn sent(
        &mut self,
        block: &Block,
        now: u64,
        patience: u64,
        record: &mut Record,
    ) -> Result<(Vec<Block>, Vec<BlockId>), Discord> {
        let _new = self.seen.insert(block.header().id());
        let received = Event::Received(Box::new(block.clone()));
        self.told(received, now, patience, record)
    }

    /// Notes that `from` sent it `block`: that member holds what the
    /// block reaches.
    pub(super) fn heard(&mut self, from: NodeId, block: &Block, due: u64) {
        self.reach.heard(&self.core, from, block);
        self.waits.heard(block.header().round(), Time::new(due));
    }

    /// Tells the member of `event` at `now`, keeps what it makes with all
    /// that came before it, sets its timer to run `patience`, and checks
    /// what it decides and commits against `record`, what the others did.
    /// Returns the blocks it made, to send, and the blocks it lacks that
    /// it did not ask for yet.
    pub(super) fn told(
        &mut self,
        event: Event,
        now: u64,
        patience: u64,
        record: &mut Record,
    ) -> Result<(Vec<Block>, Vec<BlockId>), Discord> {
        self.core.tick(Time::new(now));
        // What its node applied since the last event, it says first:
        // its node holds the state there from then on.
        let due = self.due.take();
        let applied = due.map(|applied| Event::Applied(Attested::new(applied, Applied::NONE)));
        let saved = due.map(|ledger| Event::Saved(ledger.height()));
        let mut made = Vec::new();
        let mut asked = Vec::new();
        for told in applied.into_iter().chain(saved).chain([event]) {
            let received = matches!(told, Event::Received(_));
            let step = self.core.handle(told);
            // A block that comes has the member look at all that wait.
            if received {
                self.unshown.clone_from(step.unshown());
            }
            self.lacking.clone_from(step.lacking());
            let taken = step.taken().iter();
            let taken = taken.filter_map(|id| self.core.block(*id)).cloned();
            self.loose.extend(taken);
            self.keep(&step)?;
            self.wanted = self.wanted.difference(&self.seen).copied().collect();
            let lacked: Vec<BlockId> = step
                .wanted()
                .iter()
                .copied()
                .filter(|id| !self.seen.contains(id))
                .filter(|id| self.wanted.insert(*id))
                .collect();
            // A timer that runs already for the round runs on.
            if let Some(wait) = step.timer()
                && self
                    .timer
                    .is_none_or(|(waited, _)| waited.ne(&wait.round()))
            {
                // The first wait lasts `patience`, the longest eight
                // times that.
                let first = Duration::from_nanos(patience);
                let lasts = wait.lasts(first, first.saturating_mul(8)).as_nanos();
                let ticks = u64::try_from(lasts).unwrap_or(u64::MAX);
                self.timer = Some((wait.round(), now.saturating_add(ticks)));
            }
            self.agree(&step, record)?;
            made.extend(step.made().iter().cloned());
            asked.extend(lacked);
        }
        Ok((made, asked))
    }

    /// Puts the blocks `step` made on its disk, with all that came before
    /// each, and the parcels they name.
    fn keep(&mut self, step: &Step) -> Result<(), Discord> {
        for block in step.made() {
            let round = block.header().round();
            let second = self.made.insert(round, block.header().id());
            if let (Some(_), Conduct::Honest) = (second, self.conduct) {
                return Err(Discord::TwoBlocks {
                    member: self.node(),
                    round,
                });
            }
            let named = self.loose.iter().chain([block]).filter_map(|kept| {
                let named = kept.header().payload().apart()?;
                Some((named, self.core.parcel(named)?.clone()))
            });
            self.parcels.extend(named);
            self.kept.append(&mut self.loose);
            self.kept.push(block.clone());
            let _new = self.seen.insert(block.header().id());
            self.last = Some(block.clone());
        }
        // Where it starts again from now on goes to its disk with the
        // blocks it holds for that, in place of all that was there.
        if let Some(base) = step.base() {
            self.base = Some(base.clone());
            self.kept = self.core.held().cloned().collect();
            self.loose.clear();
            let named = |block: &Block| block.header().payload().apart();
            let named: BTreeSet<Carried> = self.kept.iter().filter_map(named).collect();
            self.parcels.retain(|name, _| named.contains(name));
        }
        Ok(())
    }

    /// Checks what `step` decides and commits against `record`, which it
    /// adds to: a member with two faces decides nothing that counts.
    fn agree(&mut self, step: &Step, record: &mut Record) -> Result<(), Discord> {
        let Conduct::Honest = self.conduct else {
            return Ok(());
        };
        for decision in step.decided() {
            if !record.decided().agrees(self.given, decision) {
                return Err(Discord::Disagreed {
                    member: self.node(),
                    slot: decision.0,
                });
            }
            self.given = self.given.saturating_add(1);
        }
        for subdag in step.committed() {
            if !record.ordered().agrees(self.committed, subdag) {
                return Err(Discord::Disordered {
                    member: self.node(),
                    slot: subdag.slot(),
                });
            }
            self.committed = self.committed.saturating_add(1);
            self.due = record::applied(subdag).or(self.due);
            let read = subdag.blocks().iter();
            let read = read.filter_map(|id| Some((*id, self.core.block(*id)?.clone())));
            self.ran.extend(read);
        }
        step.certified()
            .map_or(Ok(()), |certificate| self.certify(certificate, record))
    }

    /// Checks that `certificate` holds the word of enough members for a
    /// ledger the members committed, as `record` has them: it is the
    /// highest this member got then, if it got no higher.
    fn certify(&mut self, certificate: &Certificate, record: &Record) -> Result<(), Discord> {
        let ledger = certificate.applied();
        let unsound = Discord::Miscertified {
            member: self.node(),
            height: ledger.height(),
        };
        let (members, domain) = (self.vouchers.committee(), self.vouchers.domain());
        if certificate.verify(members, domain).is_err() {
            return Err(unsound);
        }
        let mut ledgers = record.committed().iter().filter_map(record::applied);
        if !ledgers.any(|one| one.eq(&ledger)) {
            return Err(unsound);
        }
        self.certified = self.certified.max(Some(ledger.height()));
        Ok(())
    }
}
