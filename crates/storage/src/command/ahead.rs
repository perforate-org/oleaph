//! Calls whose keys and vertices lie on several shards: how one runs away
//! from them ([`run_apart`]), and what shards that trust no coordinator are
//! told of it.
//!
//! A call across shards runs ahead, at its coordinator, on what it reads
//! from each of them, and commits what it wrote in two phases
//! ([`two_phase`](crate::command::two_phase)). A shard trusted only by its
//! committee cannot take the coordinator's word for what the call wrote.
//! So the coordinator sends every shard one [`Claim`]: the call, and all it
//! read, from every shard. Each shard then
//!
//! 1. runs the call on what the claim says it read, which gives the parts
//!    of the transaction on every shard, and so its outline;
//! 2. checks what the claim says of its own keys, and of its own part of
//!    the graph, against them; and
//! 3. prepares its own part, as if it had been sent it
//!    ([`Prepare`]).
//!
//! What the claim says of another shard's keys, this shard cannot check:
//! that one does, and the transaction commits only once each part its
//! outline names is shown prepared with that outline. Each part holds the
//! claim's digest, so parts of different claims never share an outline: a
//! coordinator that tells two shards different claims commits neither
//! (`specs/ahead/ahead.qnt`).
//!
//! A call that delivers a message, as one that a request signed by its
//! caller makes, runs once however often it is sent. The shard of its
//! first key takes part whatever the call does there: its part notes the
//! message and the reply as it commits, and it prepares none that takes a
//! message it took before. So it is with what else a call leaves besides its
//! writes ([`Leaving`]): each shard finds what of it is its own to keep.

use lara_graph::NodeLabel;
use oleaph_codec::{DecodeError, Reader};
use oleaph_graph::{
    Answer, Apart, Change, EdgeIntents, Finding, Gathered, GlobalVertexId, GraphRead, Place,
    Roster, Touched, Vgp,
};
use oleaph_logs::Entry;

use crate::across::{Deadline, Primary, TxnId};
use crate::command::body::Chance;
use crate::command::body::Release;
use crate::command::call::Call;
use crate::command::kept::running::leaving::Leaving;
use crate::command::kept::running::{Kept, Ran};
use crate::command::script::Holding;
use crate::command::script::graphing::{Graphing, MOST_LISTED};
use crate::command::script::scout::{Missing, Scout, Settling, put_len};
use crate::command::two_phase::{
    ClaimDigest, Claimed, Course, Halting, MAX_PARTS, Outline, OutlineDigest, Part, Prepare,
};
use crate::command::txn::{Transaction, WriteBatch};
use crate::error::Result;
use crate::group::{holds_partition, holds_reached, roster};
use crate::outcome::Abort;
use crate::span::{SpaceId, Spans};
use crate::version::Version;

/// The keys a call runs on away from their shards, with a [`Scout`] that
/// keeps all the call read of them.
pub trait Scouting: Holding {
    /// What was read.
    fn scout(&mut self) -> &mut Scout;
}

impl Scouting for Scout {
    fn scout(&mut self) -> &mut Scout {
        self
    }
}

/// What a read finds of the graph held where a call away from its shards
/// runs, or [`Abort::Ungraphed`] when it is of another shard's.
pub type Nearby<'near> = dyn FnMut(&GraphRead) -> Result<Finding, Abort> + Send + 'near;

/// The graph as a call away from its shards finds it: as what was gathered
/// tells, with the call's own changes, and `near` for the rest, if the call
/// runs where some of it is held.
struct Afar<'near> {
    call: &'near Call,
    now: Deadline,
    settling: Settling,
    gathered: Gathered,
    apart: Apart,
    near: &'near mut Nearby<'near>,
    /// The reads it could not answer when it stopped: the first, or as many
    /// as the call named with it.
    lacks: Vec<GraphRead>,
    /// The roster it stopped at, if it did.
    unlisted: Option<Roster>,
}

/// The most reads a call away from its shards is told of at once: its client
/// makes them all at the same moment.
const MOST_LACKING: usize = 1024;

impl Afar<'_> {
    /// What `read` finds near, or why the call stops there.
    fn look(&mut self, read: GraphRead) -> Result<Finding, Abort> {
        let found = (self.near)(&read);
        if found == Err(Abort::Ungraphed) {
            self.lacks.push(read);
        }
        found
    }

    /// A partition drawn by the call and the moment it runs at: every member
    /// of a committee that runs it again draws the same.
    fn drawn(&self) -> Result<Vgp, Abort> {
        let drawn = self.call.draws(self.now);
        // One too large to write down never came here.
        let drawn = drawn.map_err(|_too_large| Abort::Ungraphed)?;
        let (seed, _) = drawn.split_first_chunk().unwrap_or((&[0; 8], &[]));
        Ok(Vgp::drawn(u64::from_le_bytes(*seed)))
    }
}

impl Graphing for Afar<'_> {
    fn read(&mut self, read: &GraphRead) -> Result<Finding, Abort> {
        loop {
            match self.apart.read(&self.gathered, read) {
                Ok(finding) => return Ok(finding),
                Err(lacks) => {
                    let found = self.look(lacks)?;
                    self.gathered.note(lacks, found);
                }
            }
        }
    }

    /// It is told of no more than it holds: a run for each number of edges
    /// would cost what reading them all at once saves.
    fn degree(&mut self, read: &GraphRead) -> Result<Option<Finding>, Abort> {
        loop {
            match self.apart.read(&self.gathered, read) {
                Ok(finding) => return Ok(Some(finding)),
                Err(lacks) => match (self.near)(&lacks) {
                    Ok(found) => self.gathered.note(lacks, found),
                    Err(Abort::Ungraphed) => return Ok(None),
                    Err(abort) => return Err(abort),
                },
            }
        }
    }

    /// Goes on past a read it lacks, to name the others too.
    fn read_each(&mut self, reads: &[GraphRead]) -> Result<Vec<Finding>, Abort> {
        let mut found = Vec::with_capacity(reads.len());
        for read in reads {
            if self.lacks.len() >= MOST_LACKING {
                break;
            }
            if self.lacks.contains(read) {
                continue;
            }
            match self.read(read) {
                Ok(finding) => found.push(finding),
                Err(Abort::Ungraphed) => {}
                Err(abort) => return Err(abort),
            }
        }
        if self.lacks.is_empty() {
            Ok(found)
        } else {
            Err(Abort::Ungraphed)
        }
    }

    /// Whoever runs it asks all the shards for what is lacking of the list:
    /// where some of it is held, the rest is not.
    fn list(&mut self, label: Option<NodeLabel>) -> Result<Option<Vec<GlobalVertexId>>, Abort> {
        let listed = self.apart.list(&self.gathered, roster(label), MOST_LISTED);
        listed.map_err(|lacks| {
            self.unlisted = Some(lacks);
            Abort::Ungraphed
        })
    }

    fn make(&mut self, change: Change) -> Result<Answer, Abort> {
        loop {
            match self.apart.make(&self.gathered, &change) {
                Ok(answer) => return Ok(answer),
                Err(lacks) => {
                    let found = self.look(lacks)?;
                    self.gathered.note(lacks, found);
                }
            }
        }
    }

    /// Near `near`, or where the call's last vertex went, as those one call
    /// adds are likely to be joined; the first goes anywhere.
    ///
    /// Calls that add one at once to the same partition meet, as they number
    /// it alike: near `near`, or by chance where it goes anywhere. The next
    /// try draws another.
    fn place(&mut self, near: &[GlobalVertexId]) -> Result<Place, Abort> {
        let drawn = self.drawn()?;
        let anywhere = Vgp::is_one;
        let near = near.iter().map(|vertex| vertex.vgp());
        let last = self.apart.last_added().map(GlobalVertexId::vgp);
        let near = Place::among(near, drawn, anywhere).map(|place| self.settling.settle(place));
        Ok(near
            .or_else(|| Place::among(last, drawn, anywhere))
            .unwrap_or_else(|| Place::anywhere(drawn, self.settling.opening(), anywhere)))
    }

    /// Nothing: each shard finds what stands in the way of its part.
    fn touched(&self) -> &Touched {
        static NOTHING: Touched = Touched::NONE;
        &NOTHING
    }
}

/// Runs `call` at `now` as [`Kept::run_beside`] does, away from the shards
/// its keys and vertices lie on.
///
/// It runs on what the scout of `holding` read of them, and on what `near`
/// finds of the graph where it runs, which the scout keeps: what it came to,
/// and what it changes in the graph and read there.
///
/// A vertex it adds has the number its partition had for the next: its shard
/// takes the part only if that is so still.
///
/// # Errors
///
/// When `holding` fails, or what the call reads of the graph that was
/// not read yet.
pub fn run_apart<H>(
    call: &Call,
    now: Deadline,
    (holding, near): (&mut H, &mut Nearby<'_>),
    kept: &Kept,
) -> Result<Result<(Ran, EdgeIntents), Abort>, H::Error>
where
    H: Scouting + Send,
    H::Error: From<Missing> + Send,
{
    let mut afar = Afar {
        call,
        now,
        settling: holding.scout().settling(),
        gathered: holding.scout().take_gathered(),
        apart: Apart::default(),
        near,
        lacks: Vec::new(),
        unlisted: None,
    };
    let ran = kept.run_beside(call, now, (holding, &mut afar));
    let Afar {
        gathered,
        apart,
        lacks,
        unlisted,
        ..
    } = afar;
    let changed = match &ran {
        Ok(Ok(ran)) if ran.is_done() || ran.wanted().is_some() => apart,
        // It changes nothing, but read what it did.
        _ => Apart::default(),
    };
    let changed = changed.into_intents(&gathered);
    holding.scout().put_gathered(gathered);
    let ran = ran?;
    if !lacks.is_empty() {
        return Err(Missing::Graph(lacks).into());
    }
    if let Some(roster) = unlisted {
        return Err(Missing::Listed(roster).into());
    }
    // What is too much to tell of cannot be sent to a shard either.
    Ok(ran.and_then(|ran| Ok((ran, changed.map_err(|_too_many| Abort::Ungraphed)?))))
}

/// What a coordinator says of a call of an app it ran: what the call read,
/// from which shards, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    space: SpaceId,
    call: Call,
    /// The version of the app it ran.
    release: Release,
    /// The moment it ran at.
    now: Deadline,
    /// What the random values it drew were made of.
    chance: Chance,
    /// Everything it read.
    read: Scout,
    /// The shards it touched, in the order of their first keys, each as the
    /// keys it held and the version it was read at.
    shards: Vec<(Spans, Version)>,
    /// How often its transaction was claimed before.
    turn: u32,
}

impl Claim {
    /// That `call`, of an app of `space` at the version `release`, ran
    /// at `now` on what `read` holds, read from `shards`. `None` when the
    /// call is no app's or carries a body, or when there
    /// are no shards, more than [`MAX_PARTS`] of them, or some that hold no
    /// keys or the same.
    #[must_use]
    pub fn new(
        (space, call): (SpaceId, Call),
        (release, now): (Release, Deadline),
        read: Scout,
        mut shards: Vec<(Spans, Version)>,
    ) -> Option<Self> {
        shards.sort_by(|(one, _), (other, _)| one.start().cmp(&other.start()));
        let mut before = Spans::default();
        let apart = shards.iter().all(|(keys, _)| {
            let alone = !keys.is_empty() && keys.within(&before).is_empty();
            keys.iter().for_each(|span| before.insert(&span));
            alone
        });
        let runs = call.app_name().is_some() && call.body().is_none();
        let stands = runs && apart && (1..=MAX_PARTS).contains(&shards.len());
        let chance = call.chance_of(Chance::Missing);
        stands.then_some(Self {
            space,
            call,
            release,
            now,
            chance,
            read,
            shards,
            turn: 0,
        })
    }

    /// The same, which takes the place of those before it, of the same
    /// transaction: that stopped for answers, or came too late.
    #[must_use]
    pub fn at_turn(self, turn: u32) -> Self {
        Self { turn, ..self }
    }

    /// The same, of a call that drew of `chance`, as far as its coordinator
    /// may choose that ([`Call::chance_of`]).
    #[must_use]
    pub fn drawing_from(self, chance: Chance) -> Self {
        let chance = self.call.chance_of(chance);
        Self { chance, ..self }
    }

    /// The call.
    #[must_use]
    pub const fn call(&self) -> &Call {
        &self.call
    }

    /// The keys of all the shards it touched.
    fn keys(&self) -> Spans {
        let mut all = Spans::default();
        let spans = self.shards.iter().flat_map(|(keys, _)| keys.iter());
        spans.for_each(|span| all.insert(&span));
        all
    }

    /// The parts of the transaction the call makes when it wrote `writes`,
    /// did `drawn` in the graph and leaves `left`, one for each shard, or
    /// what it did and leaves until it stopped, as `halting` says; `None` when it read or wrote what none of them holds, or none is there
    /// to keep some of what it leaves.
    fn parts(
        &self,
        (writes, drawn): (&WriteBatch, &EdgeIntents),
        left: &Leaving,
        halting: Option<&Halting>,
    ) -> Result<Option<Vec<Part>>> {
        let Some(app) = self.call.app_name() else {
            return Ok(None);
        };
        let all = self.keys();
        let reaches = holds_reached(&all, drawn);
        let shards: Vec<_> = self.shards.iter().map(|(keys, _)| keys).collect();
        let read = self.read.lies_in(&all) && self.read.lists_in_one(&shards);
        if !read || !writes.fits(&all) || !reaches || !left.fits(&all) {
            return Ok(None);
        }
        let claim = self.claimed()?;
        let home = halting.map(|_| self.call.home());
        if home.as_ref().is_some_and(|home| !all.contains(home)) {
            return Ok(None);
        }
        let course = |keys: &Spans| match halting {
            None => Course::Ended,
            Some(halting) if home.as_ref().is_some_and(|home| keys.contains(home)) => {
                Course::HaltsHere(Box::new(halting.clone()))
            }
            Some(_) => Course::Halts,
        };
        let part = |(keys, at): &(Spans, Version)| {
            let claimed = Claimed::new(claim, self.turn, course(keys));
            let reads = self.read.within(keys).reads();
            let transaction = Transaction::new(*at, reads, writes.within(keys));
            Part::new(self.space, transaction)
                .changing(drawn.share(|vgp| holds_partition(keys, vgp)))
                .claimed(app.clone(), self.release, claimed)
                .leaving(left.within(keys))
        };
        Ok(Some(self.shards.iter().map(part).collect()))
    }

    /// What names it in the parts it makes.
    fn claimed(&self) -> Result<ClaimDigest> {
        let mut encoded = Vec::new();
        self.encode(&mut encoded)?;
        Ok(ClaimDigest::of(&encoded))
    }

    /// Appends `space u32 | call | release | now u64 | chance | read | turn u32 |
    /// count u32 | (keys | version u64)*`, the keys as [`Spans::encode`] writes them.
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(&self.space.get().to_le_bytes());
        self.call.encode(out)?;
        self.release.encode(out);
        self.now.encode(out);
        self.chance.encode(out);
        self.read.encode(out)?;
        out.extend_from_slice(&self.turn.to_le_bytes());
        put_len(out, self.shards.len())?;
        for (keys, at) in &self.shards {
            keys.encode(out).map_err(crate::error::Error::too_large)?;
            out.extend_from_slice(&at.get().to_le_bytes());
        }
        Ok(())
    }

    /// Reads what [`Claim::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let space = SpaceId::new(reader.read()?);
        let call = Call::decode(reader)?;
        let release = Release::decode(reader)?;
        let now = Deadline::decode(reader)?;
        let chance = Chance::decode(reader)?;
        let read = Scout::decode(reader)?;
        let turn = reader.read()?;
        let mut shards = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let keys = Spans::decode(reader)?;
            shards.push((keys, Version::new(reader.read()?)));
        }
        let claim = Self::new((space, call), (release, now), read, shards);
        let claim = claim.ok_or(DecodeError::Invalid)?;
        Ok(claim.drawing_from(chance).at_turn(turn))
    }
}

/// The first phase of a call across shards, on one of them.
///
/// The shard trusts the [`Claim`] only as far as it can check it: it runs the call on the
/// claim, checks what the claim says of its own keys, and prepares its own
/// part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ahead {
    id: TxnId,
    primary: Primary,
    deadline: Deadline,
    claim: Claim,
    /// Which of the claim's shards it is for.
    place: usize,
    /// The outline the shard knows another part of the transaction was
    /// prepared with, if it does: not told, but shown to it.
    shown: Option<OutlineDigest>,
}

impl Ahead {
    /// Prepares transaction `id`, which `claim` makes, on the shard at
    /// `place` among the claim's, in the order of their keys: it is decided
    /// at `primary`, and its coordinator means to have decided it by
    /// `deadline`. `None` when the claim has no such shard.
    #[must_use]
    pub fn new(
        (id, primary, deadline): (TxnId, Primary, Deadline),
        claim: Claim,
        place: usize,
    ) -> Option<Self> {
        let placed = place < claim.shards.len();
        placed.then_some(Self {
            id,
            primary,
            deadline,
            claim,
            place,
            shown: None,
        })
    }

    /// The same, for a shard that was shown another part of the transaction
    /// prepared with `outline`, to be decided at `primary`: it prepares its
    /// own with that outline, or not at all. `None` when this one is to be
    /// decided elsewhere.
    #[must_use]
    pub fn beside(self, primary: &Primary, outline: OutlineDigest) -> Option<Self> {
        (self.primary == *primary).then_some(Self {
            shown: Some(outline),
            ..self
        })
    }

    /// The transaction.
    #[must_use]
    pub const fn id(&self) -> TxnId {
        self.id
    }

    /// The space whose shard decides it, unless that is the one of
    /// `space` that holds the keys in `held`.
    pub(crate) fn decided_elsewhere(&self, space: SpaceId, held: &Spans) -> Option<SpaceId> {
        self.primary.elsewhere(space, held)
    }

    /// By when its coordinator means to have decided it.
    #[must_use]
    pub const fn deadline(&self) -> Deadline {
        self.deadline
    }

    /// What goes by a part of the same transaction here: where it is decided, by
    /// when, and which turn of it this is.
    pub(crate) const fn stands(&self) -> (&Primary, Deadline, u32) {
        (&self.primary, self.deadline, self.claim.turn)
    }

    /// Which turn of its transaction it is for.
    #[must_use]
    pub const fn turn(&self) -> u32 {
        self.claim.turn
    }

    /// The call.
    #[must_use]
    pub const fn call(&self) -> &Call {
        &self.claim.call
    }

    /// The keys of the shard it is for.
    fn keys(&self) -> Option<&Spans> {
        self.claim.shards.get(self.place).map(|(keys, _)| keys)
    }

    /// Whether a shard of `space` that holds `held` is the one it is
    /// for.
    pub(crate) fn fits(&self, space: SpaceId, held: &Spans) -> bool {
        let keys = self.keys();
        self.claim.space == space && keys.is_some_and(|own| own.without(held).is_empty())
    }

    /// Runs the call on what the claim says it read, until it stops for answers
    /// that it has not, on a shard whose clock says `clock` and that has the app `resolve` finds: the one the
    /// coordinator ran, or none.
    pub(crate) fn run(
        self,
        clock: Deadline,
        resolve: impl FnOnce(&Call) -> std::result::Result<Kept, Abort>,
    ) -> Founded {
        let unfounded = Abort::Unfounded(self.id);
        if !self.claim.now.is_near(clock) {
            return Founded::refused(0, unfounded);
        }
        let kept = match resolve(&self.claim.call) {
            Ok(kept) if kept.release() == Some(self.claim.release) => {
                kept.drawing_from(self.claim.chance)
            }
            Ok(_) => return Founded::refused(0, Abort::Reinstalled),
            Err(abort) => return Founded::refused(0, abort),
        };
        let mut read = self.claim.read.clone();
        // All it read, its claim tells.
        let nowhere = &mut |_read: &GraphRead| Err(Abort::Ungraphed);
        let claim = &self.claim;
        let call = claim.call.clone().awaiting();
        let ran = run_apart(&call, claim.now, (&mut read, nowhere), &kept);
        let (mut ran, drawn) = match ran {
            Ok(Ok(ran)) => ran,
            Ok(Err(abort)) => return Founded::refused(0, abort),
            // What it burned until then is not told: it counts as all it
            // may.
            Err(_missing) => return Founded::refused(kept.allowance().fuel().get(), unfounded),
        };
        let burned = ran.burned();
        // One shard tells of it.
        let logged = (self.place == 0).then(|| ran.logged().cloned()).flatten();
        let halted = ran.take_halted();
        let (reply, writes, asked, stopped) = ran.into_parts();
        let (writes, wanted) = match (halted, stopped) {
            (Some((wanted, held)), _) => (held, Some(wanted)),
            (None, Some(abort)) => return Founded::refused(burned, abort),
            (None, None) => (writes, None),
        };
        let left = Leaving::of(&call, &reply, asked);
        let halting = wanted.map(|wanted| Halting::new(call, wanted));
        let part = self.prepared((&writes, &drawn), &left, halting.as_ref());
        let part = part.ok_or(unfounded);
        Founded {
            burned,
            part,
            logged,
        }
    }

    /// The part of the shard it is for when the call wrote `writes`, did
    /// `drawn` in the graph and leaves `left`, if it stopped as `halting` says, and what the claim says of the shard's keys, unless the claim does not hold
    /// together.
    fn prepared(
        self,
        did: (&WriteBatch, &EdgeIntents),
        left: &Leaving,
        halting: Option<&Halting>,
    ) -> Option<(Prepare, Scout)> {
        // The shard that has its requests sent is the one that decides, and that
        // knows which turn is the last.
        let home = || Primary::new(self.claim.space, self.claim.call.home());
        let goes_on = halting.is_some() || self.claim.turn > 0;
        if goes_on && self.primary != home() {
            return None;
        }
        let parts = self.claim.parts(did, left, halting).ok()??;
        let digests = parts.iter().map(Part::digest);
        let outline = Outline::of(digests.collect::<Result<Vec<_>>>().ok()?)?;
        if self.shown.is_some_and(|shown| shown != outline.digest()) {
            return None;
        }
        let read = self.claim.read.within(self.keys()?);
        let part = parts.into_iter().nth(self.place)?;
        let prepare = Prepare::new(self.id, self.primary, self.deadline, outline, part);
        Some((prepare, read))
    }

    /// Appends `id u128 | primary | deadline u64 | place u32 | claim`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.id.encode(out);
        self.primary
            .encode(out)
            .map_err(crate::error::Error::too_large)?;
        self.deadline.encode(out);
        put_len(out, self.place)?;
        self.claim.encode(out)
    }

    /// Reads what [`Ahead::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = TxnId::decode(reader)?;
        let primary = Primary::decode(reader)?;
        let deadline = Deadline::decode(reader)?;
        let place = usize::try_from(reader.read::<u32>()?).map_err(|_| DecodeError::Invalid)?;
        let claim = Claim::decode(reader)?;
        Self::new((id, primary, deadline), claim, place).ok_or(DecodeError::Invalid)
    }
}

/// What an [`Ahead`] came to on one shard.
#[derive(Debug)]
pub(crate) struct Founded {
    burned: u64,
    part: std::result::Result<(Prepare, Scout), Abort>,
    logged: Option<Entry>,
}

impl Founded {
    const fn refused(burned: u64, abort: Abort) -> Self {
        Self {
            burned,
            part: Err(abort),
            logged: None,
        }
    }

    /// The fuel the run burned.
    pub(crate) const fn burned(&self) -> u64 {
        self.burned
    }

    /// What is to be logged of the run, by the first of the shards alone.
    pub(crate) const fn take_logged(&mut self) -> Option<Entry> {
        self.logged.take()
    }

    /// The shard's part, to prepare once its keys hold what the claim says
    /// of them, or why there is none.
    pub(crate) fn into_part(self) -> std::result::Result<(Prepare, Scout), Abort> {
        self.part
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{Direction, EdgeLabel, NodeId};
    use oleaph_graph::{EdgeIntent, Ends, Found, Neighbors};

    use super::*;
    use crate::Digest;
    use crate::command::Command;
    use crate::command::outcall::message::{Delivery, MessageId};
    use crate::command::script::asked::Asked;
    use crate::outcome::Interpreted;
    use crate::span::{End, Span};

    /// What the call names at once and lacks, it is told of at once, each
    /// read once and no more of them than its client makes at a time.
    #[test]
    fn a_call_away_names_all_it_lacks_of_what_it_reads_at_once() {
        let call = Call::app("shop".parse().unwrap(), Vec::new(), Vec::new(), Vec::new());
        let read = |node| {
            let vertex = GlobalVertexId::new(Vgp::new(1), NodeId::new(node));
            GraphRead::Labels(vertex)
        };
        let lacking = |nodes: &[u32], held: u32| {
            let near = &mut |asked: &GraphRead| match asked {
                asked if *asked == read(held) => Ok(Ok(Found::Labels(Vec::new()))),
                asked if *asked == read(u32::MAX - 1) => Err(Abort::Exhausted),
                _ => Err(Abort::Ungraphed),
            };
            let mut afar = Afar {
                call: &call,
                now: Deadline::ZERO,
                settling: Settling::Beside,
                gathered: Gathered::default(),
                apart: Apart::default(),
                near,
                lacks: Vec::new(),
                unlisted: None,
            };
            let reads: Vec<_> = nodes.iter().copied().map(read).collect();
            let found = afar.read_each(&reads).map(|found| found.len());
            (found, afar.lacks)
        };
        let lacks = |nodes: &[u32]| nodes.iter().copied().map(read).collect::<Vec<_>>();
        assert_eq!(lacking(&[0, 0], 0), (Ok(2), Vec::new()));
        assert_eq!(
            lacking(&[1, 0, 2, 1], 0),
            (Err(Abort::Ungraphed), lacks(&[1, 2]))
        );
        let (stopped, _) = lacking(&[1, u32::MAX - 1], 0);
        assert_eq!(stopped, Err(Abort::Exhausted));
        let many: Vec<u32> = (1..=1025).collect();
        let (_, told) = lacking(&many, 0);
        assert_eq!(told, lacks(&many[..1024]));
    }

    /// A part a shard prepares of a transaction tells which space's
    /// shard decides it, where that is another.
    #[test]
    fn a_part_tells_whether_another_shard_decides_it() {
        let [ours, theirs] = [1, 2].map(SpaceId::new);
        let [held, beside] = [("", End::Before(b"m".to_vec())), ("m", End::Unbounded)]
            .map(|(start, end)| Spans::from(Span::new(start, end).unwrap()));
        let call = Call::app("shop".parse().unwrap(), Vec::new(), Vec::new(), Vec::new());
        let ran = (Digest::component(b"asks").into(), Deadline::ZERO);
        let mut read = Scout::default();
        read.read(b"a".to_vec(), None);
        let shards = [held.clone(), beside].map(|keys| (keys, Version::new(1)));
        let claim = Claim::new((ours, call), ran, read, shards.to_vec()).unwrap();
        let of = (TxnId::new(7), Primary::new(theirs, "a"), Deadline::ZERO);
        let part = Command::Ahead(Box::new(Ahead::new(of, claim, 0).unwrap()));
        assert_eq!(part.decided_elsewhere(ours, &held), Some(theirs));
        assert_eq!(part.decided_elsewhere(theirs, &held), None, "here");
        assert_eq!(Command::Tick.decided_elsewhere(ours, &held), None);
    }

    /// A call away counts the edges it is told of, and asks for their number
    /// only where that is known at once: then it does not read them.
    #[test]
    fn a_call_away_reads_no_more_edges_than_it_may() {
        let call = Call::app("shop".parse().unwrap(), Vec::new(), Vec::new(), Vec::new());
        let vertex = |node| GlobalVertexId::new(Vgp::new(1), NodeId::new(node));
        let edges = |node| Neighbors::new(vertex(node), EdgeLabel::new(2), Direction::Outgoing);
        // The first is held here, the second told of.
        let reading = |most, degree: Result<Finding, Abort>| {
            let held = [
                (GraphRead::Degree(edges(0)), degree),
                (
                    GraphRead::Neighbors(edges(0)),
                    Ok(Ok(Found::Neighbors(vec![vertex(9); 2]))),
                ),
            ];
            let near = &mut |asked: &GraphRead| {
                let found = held.iter().find(|(read, _)| read == asked);
                found.map_or(Err(Abort::Ungraphed), |(_, found)| found.clone())
            };
            let mut gathered = Gathered::default();
            gathered.note(
                GraphRead::Neighbors(edges(1)),
                Ok(Found::Neighbors(vec![vertex(9); 3])),
            );
            let mut afar = Afar {
                call: &call,
                now: Deadline::ZERO,
                settling: Settling::Beside,
                gathered,
                apart: Apart::default(),
                near,
                lacks: Vec::new(),
                unlisted: None,
            };
            let reads = [0, 1].map(|node| GraphRead::Neighbors(edges(node)));
            let found = afar.read_within(&reads, most);
            assert!(afar.lacks.is_empty(), "no number is asked for");
            found.map(|found| found.map(|found| found.len()))
        };
        let two = || Ok(Ok(Found::Degree(2)));
        assert_eq!(reading(5, two()), Ok(Some(2)));
        assert_eq!(reading(6, Err(Abort::Ungraphed)), Ok(Some(2)), "not known");
        assert_eq!(reading(1, two()), Ok(None), "its number alone is too large");
        assert_eq!(reading(5, Err(Abort::Exhausted)), Err(Abort::Exhausted));
    }

    #[test]
    fn a_claim_has_parts_for_its_own_shards_alone() {
        let at = |slot| crate::group::beside(Vgp::new(slot)).to_vec();
        let held = Span::new(at(1), End::Before(at(2))).unwrap();
        let call = Call::app("shop".parse().unwrap(), Vec::new(), Vec::new(), Vec::new());
        let parts_of = |made: &Call, (read, written, linked): (&[u32], &[u32], &[u32])| {
            let mut scout = Scout::default();
            for slot in read {
                scout.read(at(*slot), None);
            }
            let writes = written
                .iter()
                .fold(WriteBatch::new(), |batch, slot| batch.put(at(*slot), "1"));
            let links = linked.iter().map(|vgp| {
                let vertex = |node| GlobalVertexId::new(Vgp::new(*vgp), NodeId::new(node));
                EdgeIntent::link(Ends::new(vertex(0), EdgeLabel::new(2), vertex(1)))
            });
            let claim = Claim::new(
                (SpaceId::DEFAULT, made.clone()),
                (Digest::component(b"shop").into(), Deadline::ZERO),
                scout,
                vec![(Spans::from(held.clone()), Version::ZERO)],
            );
            let left = Leaving::of(made, &Interpreted::Replied(Vec::new()), Asked::default());
            let parts = claim.unwrap();
            let parts = parts.parts((&writes, &links.collect()), &left, None);
            parts.unwrap().map(|parts| parts.len())
        };
        let parts = |read, written, linked| parts_of(&call, (read, written, linked));
        assert_eq!(parts(&[1], &[1], &[1]), Some(1), "all its own");
        assert_eq!(parts(&[2], &[1], &[1]), None, "a key read of none");
        assert_eq!(parts(&[1], &[2], &[1]), None, "one written of none");
        assert_eq!(parts(&[1], &[1], &[2]), None, "an edge of none");
        let delivery = Delivery::new(MessageId::new([1; 20]), Deadline::from_millis(1));
        let taken = call.clone().delivering(delivery);
        let homeless = parts_of(&taken, (&[1], &[1], &[1]));
        assert_eq!(homeless, None, "none keeps that it took the message");
    }
}
