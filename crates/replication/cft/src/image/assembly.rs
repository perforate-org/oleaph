//! The replica's part: an image on its way in, a span beside another.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::ops::Bound;

use super::footprint::Footprint;
use super::sources::Sources;
use super::{
    CHUNKS, Chunk, Hash, Held, Image, Mark, Next, Rest, SPANS, Span, Stage, Transfer, hash,
};
use crate::log::Base;
use crate::position::{Index, Position, Term, Time};
use oleaph_consensus::NodeId;

/// How long a replica waits for the chunks it asked for before a new
/// offer of the same image makes it ask again.
pub(super) const ASK_AGAIN: u64 = 200;

/// How long it waits for those of one span while others come.
pub(super) const SPAN_AGAIN: u64 = 5_000;

/// How many chunks a replica reads ahead in a span to name them, of its own
/// image and of what a stage came with.
const OWN: usize = 4;

/// What an offer or a chunk leads to.
pub(crate) enum Assembled<S> {
    /// These go to those members, if there are any.
    Asks(Vec<(NodeId, Transfer)>),
    /// The image is whole.
    Whole {
        /// Who offered it.
        leader: NodeId,
        /// The leader's term.
        term: Term,
        /// The snapshot the image stands for.
        base: Base,
        /// Every chunk, taken.
        stage: S,
    },
}

/// The image a replica is being sent.
pub(crate) struct Assembly<S> {
    partial: Option<Partial<S>>,
}

impl<S> Default for Assembly<S> {
    fn default() -> Self {
        Self { partial: None }
    }
}

/// An offer, taken apart.
pub(crate) struct Offered {
    term: Term,
    base: Base,
    footprint: Footprint,
    size: u64,
    parts: Vec<Mark>,
    sources: Sources,
}

impl Offered {
    /// The image of the snapshot `base`, of about `size` bytes, which `parts`
    /// part, as the leader of `term`, whose machine has that footprint there,
    /// offers it, from `sources`.
    pub(crate) fn new(
        (term, base, footprint): (Term, Base, Footprint),
        size: u64,
        parts: Vec<Mark>,
        sources: Sources,
    ) -> Self {
        Self {
            term,
            base,
            footprint,
            size,
            parts,
            sources,
        }
    }
}

impl<S: Stage> Assembly<S> {
    /// Takes the leader's offer: starts on a new image, or asks again for what
    /// the one it is on lacks once the leader has had a while to send it.
    /// `held` is the replica's own, and `stage` makes the stage when it is
    /// not on one yet.
    pub(crate) fn offered<I: Image>(
        &mut self,
        offered: Offered,
        held: Option<&Held<I>>,
        stage: impl FnOnce() -> io::Result<S>,
        now: Time,
    ) -> io::Result<Assembled<S>> {
        let taken = match self.partial.take() {
            // Another leader offers the image that those before it did, parted
            // as it will: what is under way goes on.
            Some(partial) if partial.is(&offered) => Ok(partial.offered_by(offered)),
            // No version of a key in an older image is past those in a newer one.
            // What a machine has that made something else of the same log, nobody
            // knows.
            Some(partial) if partial.base.last().index() < offered.base.last().index() => {
                partial.over(offered, now)
            }
            Some(_) | None => stage().map(|stage| Partial::new(offered, stage, now)),
        };
        Ok(self.on(taken?.goes_on(held, now)?))
    }

    /// Takes what comes `next` after a mark in the image at `at`, as `from`
    /// sends it, and asks for more.
    pub(crate) fn chunk<I: Image>(
        &mut self,
        (from, at): (NodeId, Position),
        (after, next): (&Mark, &Next),
        held: Option<&Held<I>>,
        now: Time,
    ) -> io::Result<Assembled<S>> {
        let Some(mut partial) = self.partial.take_if(|partial| partial.base.last() == at) else {
            return Ok(Assembled::Asks(Vec::new()));
        };
        match partial.take((from, after), next, held, now)? {
            Took::Fits => Ok(self.on(partial.goes_on(held, now)?)),
            // The next offer starts the image again.
            Took::Strays => Ok(Assembled::Asks(Vec::new())),
        }
    }

    /// `from` does not have the image at `at`: asks others for what it was asked
    /// for.
    pub(crate) fn lacks<I: Image>(
        &mut self,
        from: NodeId,
        at: Position,
        held: Option<&Held<I>>,
        now: Time,
    ) -> io::Result<Assembled<S>> {
        let Some(mut partial) = self.partial.take_if(|partial| partial.base.last() == at) else {
            return Ok(Assembled::Asks(Vec::new()));
        };
        partial.lacks(from, now);
        Ok(self.on(partial.goes_on(held, now)?))
    }

    /// Lets go of the image on its way in if the replica holds the log up to
    /// `applied`, where the image ends or later, by other means.
    pub(crate) fn overtaken(&mut self, applied: Index) -> io::Result<()> {
        let over = self
            .partial
            .take_if(|partial| partial.base.last().index() <= applied);
        over.map_or(Ok(()), |partial| partial.stage.discard())
    }

    /// Goes on with the image if some of it is to come yet.
    fn on(&mut self, went: Went<S>) -> Assembled<S> {
        match went {
            Went::Whole(whole) => whole.assembled(),
            Went::On(partial, asks) => {
                self.partial = Some(partial);
                Assembled::Asks(asks)
            }
        }
    }
}

/// Whether what came fits what was asked for.
enum Took {
    Fits,
    Strays,
}

/// How far an image is.
enum Went<S> {
    /// It is all in.
    Whole(Partial<S>),
    /// Some of it is to come yet, and is asked for.
    On(Partial<S>, Vec<(NodeId, Transfer)>),
}

/// An ask that is under way.
#[derive(Clone, Copy)]
struct Asked {
    of: NodeId,
    /// When the replica asked, or had some of it last.
    at: Time,
}

/// A chunk that a replica has: what comes after `after`, up to its end.
struct Has {
    after: Mark,
    hash: Hash,
}

/// A span of the image that is not in yet.
struct Lane {
    /// What is left of it.
    span: Span,
    /// Whom the replica asked for it, while more is to come.
    asked: Option<Asked>,
    /// The next chunks of the replica's own image, each with where it ends.
    own: VecDeque<(Mark, Has)>,
    /// From where the stage may hold chunks that are not named yet, which it
    /// came with.
    unnamed: Option<Mark>,
}

/// The chunks in a stage, by where they end.
#[derive(Default)]
struct Staged {
    chunks: BTreeMap<Mark, Has>,
    /// Where those end of which the image on its way in may have taken some
    /// away.
    short: BTreeSet<Mark>,
}

impl Staged {
    /// The one that ends at `end`.
    fn get(&self, end: &Mark) -> Option<&Has> {
        self.chunks.get(end)
    }

    /// Those that lie in `span` whole.
    fn within(&self, span: &Span) -> impl Iterator<Item = &Has> {
        let after = &span.after;
        let past = span
            .until
            .as_ref()
            .map_or(Bound::Unbounded, Bound::Included);
        self.chunks
            .range::<Mark, _>((Bound::Excluded(after), past))
            .filter(move |(_, has)| has.after >= *after)
            .map(|(_, has)| has)
    }

    /// Another image comes in, over what there is up to `stays`. It may have a
    /// whole chunk again of which the one before took some away.
    fn cut(&mut self, stays: &Mark) {
        let short = std::mem::take(&mut self.short);
        self.chunks
            .retain(|end, _| end <= stays && !short.contains(end));
    }

    /// `chunk` was put in after `after`, in place of what was.
    fn put(&mut self, after: &Mark, chunk: &Chunk) {
        self.forget(after, Some(&chunk.end));
        self.name(after, chunk);
    }

    /// `chunk` is there after `after`. So are the others, which it may share
    /// some with: what is there did not change.
    fn name(&mut self, after: &Mark, chunk: &Chunk) {
        let has = Has {
            after: after.clone(),
            hash: hash(&chunk.bytes),
        };
        let _over = self.chunks.insert(chunk.end.clone(), has);
        let _short = self.short.remove(&chunk.end);
    }

    /// The chunks that end between two marks are not there any more. Of one
    /// that ends later, what lies after them still is. That is all of it if the
    /// same image has such a chunk there: one that ends where this one does, of
    /// the same bytes, after what was put in before it.
    /// It has to count: the leader may have said already that the replica has it.
    fn forget(&mut self, after: &Mark, until: Option<&Mark>) {
        let past = until.map_or(Bound::Unbounded, Bound::Included);
        let within = self.chunks.range::<Mark, _>((Bound::Excluded(after), past));
        let gone: Vec<Mark> = within.map(|(end, _)| end.clone()).collect();
        for end in gone {
            let _gone = self.chunks.remove(&end);
        }
        let Some(until) = until else {
            return;
        };
        let mut later = self
            .chunks
            .range_mut::<Mark, _>((Bound::Excluded(until), Bound::Unbounded));
        if let Some((end, across)) = later.next().filter(|(_, has)| has.after < *until) {
            across.after = until.clone();
            let _new = self.short.insert(end.clone());
        }
    }
}

/// An image that is on its way in.
struct Partial<S> {
    term: Term,
    base: Base,
    footprint: Footprint,
    sources: Sources,
    stage: S,
    /// The chunks in the stage, by where they end: of this image, and of the
    /// ones before it where this one is not in yet.
    staged: Staged,
    lanes: Vec<Lane>,
    /// When some of it last came.
    heard: Time,
}

/// The spans between `parts`.
fn lanes(parts: &[Mark]) -> Vec<Lane> {
    let start = Mark::START;
    let starts = std::iter::once(&start).chain(parts);
    let ends = parts.iter().map(Some).chain(std::iter::once(None));
    let spans = starts.zip(ends);
    spans
        .filter(|(after, until)| until.is_none_or(|until| *after < until))
        .map(|(after, until)| Lane {
            span: Span::new(after.clone(), until.cloned()),
            asked: None,
            own: VecDeque::new(),
            unnamed: Some(after.clone()),
        })
        .collect()
}

impl<S: Stage> Partial<S> {
    fn new(offered: Offered, stage: S, now: Time) -> Self {
        Self {
            term: offered.term,
            base: offered.base,
            footprint: offered.footprint,
            lanes: lanes(&offered.parts),
            sources: offered.sources,
            stage,
            staged: Staged::default(),
            heard: now,
        }
    }

    /// Whether it is the image `offered`.
    fn is(&self, offered: &Offered) -> bool {
        (&self.base, self.footprint) == (&offered.base, offered.footprint)
    }

    /// The same image, as its leader `offered` it last.
    fn offered_by(self, offered: Offered) -> Self {
        Self {
            term: self.term.max(offered.term),
            sources: offered.sources.knowing(&self.sources),
            ..self
        }
    }

    /// All of it is in the stage.
    fn assembled(self) -> Assembled<S> {
        Assembled::Whole {
            leader: self.sources.leader(),
            term: self.term,
            base: self.base,
            stage: self.stage,
        }
    }

    /// `from` does not have it at `now`, and gives up what it was asked for,
    /// unless it leads: it is asked again then, once it had a while.
    fn lacks(&mut self, from: NodeId, now: Time) {
        self.sources.lacks(from, now);
        if from != self.sources.leader() {
            for lane in &mut self.lanes {
                let _was = lane.asked.take_if(|asked| asked.of == from);
            }
        }
    }

    /// The image `offered`, over what is in of this one.
    fn over(mut self, mut offered: Offered, now: Time) -> io::Result<Self> {
        offered.sources = offered.sources.knowing(&self.sources);
        let stays = self.stage.begin(offered.size)?;
        let mut staged = self.staged;
        staged.cut(&stays);
        let all_named = self.lanes.iter().all(|lane| lane.unnamed.is_none());
        let mut over = Self::new(offered, self.stage, now);
        over.staged = staged;
        if all_named {
            for lane in &mut over.lanes {
                lane.unnamed = None;
            }
        }
        Ok(over)
    }

    /// Puts what comes `next` after `after` in, which `from` sent. What comes twice, or late,
    /// changes nothing.
    fn take<I: Image>(
        &mut self,
        (from, after): (NodeId, &Mark),
        next: &Next,
        held: Option<&Held<I>>,
        now: Time,
    ) -> io::Result<Took> {
        let slot = self.lanes.iter().position(|lane| lane.span.after == *after);
        let Some((slot, lane)) = slot.and_then(|slot| Some((slot, self.lanes.get(slot)?))) else {
            return Ok(Took::Fits);
        };
        let span = lane.span.clone();
        if next.end().is_some_and(|end| !span.holds(end)) {
            return Ok(Took::Strays);
        }
        match next {
            Next::Nothing => self.clear(&span)?,
            Next::Chunk(chunk, _) => self.put(after, chunk)?,
            Next::Known(end, hash, _) => {
                if !self.has(slot, (end, *hash), held)? {
                    return Ok(Took::Strays);
                }
            }
        }
        self.heard = now;
        let on = next.end().filter(|end| span.until.as_ref() != Some(end));
        match on.zip(self.lanes.get_mut(slot)) {
            None => drop(self.lanes.remove(slot)),
            Some((end, going)) => {
                going.goes_on(end.clone(), next.rest(), Asked { of: from, at: now });
            }
        }
        Ok(Took::Fits)
    }

    /// Has the stage hold the chunk that `hash` names, which ends at `end`, as
    /// the next of the lane at `slot`. Returns whether the replica has it.
    fn has<I: Image>(
        &mut self,
        slot: usize,
        (end, hash): (&Mark, Hash),
        held: Option<&Held<I>>,
    ) -> io::Result<bool> {
        let Some(lane) = self.lanes.get(slot) else {
            return Ok(false);
        };
        let after = lane.span.after.clone();
        let staged = self.staged.get(end);
        if let Some(staged) = staged.filter(|has| has.hash == hash && has.after >= after) {
            let gap = Span::new(after, Some(staged.after.clone()));
            self.clear(&gap)?;
            return Ok(true);
        }
        let own = lane.own.iter().find(|(_, own)| own.hash == hash);
        let Some(((until, own), held)) = own.zip(held) else {
            return Ok(false);
        };
        let span = Span::new(own.after.clone(), Some(until.clone()));
        let chunk = held.first(&span)?;
        // The replica may have taken another image since it named it.
        let Some(chunk) = chunk.filter(|chunk| self::hash(&chunk.bytes) == hash) else {
            return Ok(false);
        };
        self.put(&after, &Chunk::new(end.clone(), chunk.bytes))?;
        Ok(true)
    }

    /// Puts `chunk` in after `after`.
    fn put(&mut self, after: &Mark, chunk: &Chunk) -> io::Result<()> {
        self.stage.put(after, chunk)?;
        self.staged.put(after, chunk);
        Ok(())
    }

    /// Has the stage hold nothing in `span`.
    fn clear(&mut self, span: &Span) -> io::Result<()> {
        if span.until.as_ref() == Some(&span.after) {
            return Ok(());
        }
        self.stage.clear(span)?;
        self.staged.forget(&span.after, span.until.as_ref());
        Ok(())
    }

    /// Is whole, or asks for more of itself.
    fn goes_on<I: Image>(mut self, held: Option<&Held<I>>, now: Time) -> io::Result<Went<S>> {
        if self.lanes.is_empty() {
            return Ok(Went::Whole(self));
        }
        let asks = self.asks(held, now)?;
        Ok(Went::On(self, asks))
    }

    /// Asks at `now` for what comes next in each lane, unless that may still
    /// be on its way. The first chunk of all comes alone.
    fn asks<I: Image>(
        &mut self,
        held: Option<&Held<I>>,
        now: Time,
    ) -> io::Result<Vec<(NodeId, Transfer)>> {
        let heads = self.lanes.first();
        let headless = heads.is_some_and(|lane| lane.span.after == Mark::START);
        let most = if headless { 1 } else { SPANS };
        let quiet = now >= self.heard.after(ASK_AGAIN);
        let patience = if quiet { ASK_AGAIN } else { SPAN_AGAIN };
        for lane in &mut self.lanes {
            if let Some(late) = lane.asked.take_if(|asked| now >= asked.at.after(patience)) {
                self.sources.lacks(late.of, now);
            }
        }
        let under_way = self.lanes.iter().filter_map(|lane| lane.asked);
        let mut owing: Vec<NodeId> = under_way.map(|asked| asked.of).collect();
        let mut asks = Vec::new();
        for lane in self.lanes.iter_mut().take(most) {
            if lane.asked.is_some() {
                continue;
            }
            let owes = |node| owing.iter().filter(|owing| **owing == node).count();
            let of = if headless {
                self.sources.leader()
            } else {
                self.sources.next(owes, now)
            };
            owing.push(of);
            lane.asked = Some(Asked { of, at: now });
            if !headless {
                lane.name(&self.stage, &mut self.staged)?;
            }
            let want = Transfer::Want {
                term: self.term,
                at: self.base.last(),
                footprint: self.footprint,
                span: lane.span.clone(),
                holds: lane.holds(&self.staged, held)?,
            };
            asks.push((of, want));
        }
        Ok(asks)
    }
}

impl Lane {
    /// It is in up to `end`, as `by` sent it then.
    fn goes_on(&mut self, end: Mark, rest: Rest, by: Asked) {
        self.span.after = end;
        self.asked = match rest {
            Rest::Comes => Some(by),
            Rest::Waits => None,
        };
    }

    /// Names the next chunks that the stage came with: what is there of an
    /// image that a replica was sent before it started again.
    fn name<S: Stage>(&mut self, stage: &S, staged: &mut Staged) -> io::Result<()> {
        let Some(unnamed) = self.unnamed.take() else {
            return Ok(());
        };
        let mut from = unnamed.max(self.span.after.clone());
        while staged.within(&self.span).take(OWN).count() < OWN {
            let rest = Span::new(from, self.span.until.clone());
            let next = stage.first(&rest)?.filter(|chunk| rest.holds(&chunk.end));
            let Some(chunk) = next else {
                return Ok(());
            };
            staged.name(&rest.after, &chunk);
            from = chunk.end;
        }
        self.unnamed = Some(from);
        Ok(())
    }

    /// The chunk that comes next in the replica's own image, after those it
    /// read.
    fn read<I: Image>(&self, held: &Held<I>) -> io::Result<Option<(Mark, Has)>> {
        let after = self.own.back().map_or(&self.span.after, |(end, _)| end);
        let next = Span::new(after.clone(), self.span.until.clone());
        let chunk = held.first(&next)?;
        Ok(chunk.map(|chunk| {
            let hash = hash(&chunk.bytes);
            (
                chunk.end,
                Has {
                    after: next.after,
                    hash,
                },
            )
        }))
    }

    /// The hashes of the next chunks that the stage has of an image before, or
    /// the replica's own image has.
    fn holds<I: Image>(
        &mut self,
        staged: &Staged,
        held: Option<&Held<I>>,
    ) -> io::Result<Vec<Hash>> {
        let after = &self.span.after;
        // Those that lie in the lane whole: no other lane changes them.
        let within = staged.within(&self.span).map(|has| has.hash);
        let mut holds: Vec<Hash> = within.take(CHUNKS).collect();
        if let Some(held) = held {
            while self.own.front().is_some_and(|(end, _)| end <= after) {
                let _past = self.own.pop_front();
            }
            while let Some(own) = (self.own.len() < OWN)
                .then(|| self.read(held))
                .transpose()?
                .flatten()
            {
                self.own.push_back(own);
            }
            holds.extend(self.own.iter().map(|(_, own)| own.hash));
        }
        Ok(holds)
    }
}
