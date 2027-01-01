//! The states a member hands to whoever lags, a part at a time.
//!
//! One that takes a large state needs longer for it than the shard does for
//! the next checkpoint. Were the state gone by then, it would have to look
//! through all that it took again to find what the next one shares with that,
//! and would never have all of one. So a state that someone takes stays until
//! it did, also once the member settled on another: the files its keys are in
//! are open, whatever became of their names.
//!
//! The blocks after it stay too, for a while: the one that has it goes on
//! with those. Were they gone, it would need the next state, and the blocks
//! after that would be gone in turn once it had that.

use std::sync::Arc;
use std::time::Duration;

use oleaph_consensus::NodeId;

use super::Offered;
use crate::checkpoint::{Height, Part};
use crate::dag::Message;
use crate::replica::Whole;
use crate::view::Time;

/// How long after someone asked for a part of a state, or for more of the
/// blocks after it, it still takes that, for all the member knows.
const PATIENCE: Duration = Duration::from_secs(30);

/// For how many states that the member settled on since it lends one at most:
/// one that never has enough holds no more than this of what the shard
/// overwrote.
const TERM: u32 = 64;

/// For how many of them it keeps the blocks after the one it lends. One that
/// takes longer has a state so old by then that the next, of which it lacks
/// little, comes sooner than the blocks between.
const SPAN: u32 = 8;

/// A part of a state for one that asks for it, yet to be read: that takes long
/// where much is to be looked through, and holds up nothing else the member
/// does if it is made elsewhere.
#[derive(Debug, Clone)]
pub struct Handout {
    to: NodeId,
    whole: Arc<Whole>,
    part: Part,
}

impl Handout {
    /// Who asked for it.
    #[must_use]
    pub const fn to(&self) -> NodeId {
        self.to
    }

    /// What to send, if the state has such a part and that can be read.
    #[must_use]
    pub fn make(&self) -> Option<Message> {
        let (whole, height) = (&self.whole, self.whole.height());
        match &self.part {
            Part::Chunk(index) => {
                let chunk = whole.chunk(height, *index);
                chunk.map(|bytes| Message::Chunk(height, *index, bytes))
            }
            Part::Manifest => {
                let manifest = whole.manifest(height);
                manifest.map(|manifest| Message::Manifest(height, manifest))
            }
            Part::Keys(way, tips) => {
                let portions = whole.help(height, way, tips);
                portions.map(|portions| Message::Portions(height, way.clone(), portions))
            }
        }
    }
}

/// A state the member settled on once, which others take.
#[derive(Debug)]
struct Lent {
    whole: Arc<Whole>,
    /// When someone asked for a part of it last.
    asked: Time,
    /// How many it settled on since.
    since: u32,
}

impl Lent {
    /// Whether someone takes it still, at `now`.
    fn is_taken(&self, now: Time) -> bool {
        self.since < TERM && now <= self.asked.after(PATIENCE)
    }

    /// Whether whoever takes it may go on with the blocks after it.
    const fn is_recent(&self) -> bool {
        self.since < SPAN
    }
}

/// The states a member hands over: the one it settled on, and one before that
/// which someone still takes.
#[derive(Debug, Default)]
pub(in crate::dag::member) struct Lending {
    offered: Option<Offered>,
    /// When someone asked for a part of that last.
    asked: Option<Time>,
    lent: Option<Lent>,
    /// The last state saved, the blocks before which stay for whoever takes
    /// an earlier one.
    saved: Option<Height>,
}

impl Lending {
    /// It hands over `offered`, if the member settled on a state.
    pub(in crate::dag::member) fn new(offered: Option<Offered>) -> Self {
        Self {
            offered,
            ..Self::default()
        }
    }

    /// The state the member settled on.
    pub(in crate::dag::member) fn whole(&self) -> Option<&Whole> {
        self.offered.as_ref().map(Offered::whole)
    }

    /// What shows that state to others, if it is one after the height `began`.
    pub(in crate::dag::member) fn shown_after(&self, began: Option<Height>) -> Option<Message> {
        let offered = self.offered.as_ref()?;
        (began < Some(offered.whole.height())).then(|| offered.shown.clone())
    }

    /// The state the member settled on, with what shows it.
    #[cfg(test)]
    pub(in crate::dag::member) const fn offered(&self) -> Option<&Offered> {
        self.offered.as_ref()
    }

    /// The member settled on `offered`, at `now`: the one before stays if
    /// someone takes it, unless an earlier one does.
    pub(in crate::dag::member) fn settle(&mut self, offered: Option<Offered>, now: Time) {
        let before = std::mem::replace(&mut self.offered, offered);
        if let Some(lent) = &mut self.lent {
            lent.since = lent.since.saturating_add(1);
        }
        self.look(now);
        let taken = before.zip(self.asked.take()).map(|(before, asked)| Lent {
            whole: before.whole,
            asked,
            since: 1,
        });
        if self.lent.is_none() {
            self.lent = taken;
            self.look(now);
        }
    }

    /// Lets go of a state that nobody takes any more, at `now`.
    fn look(&mut self, now: Time) {
        let _done = self.lent.take_if(|lent| !lent.is_taken(now));
    }

    /// Someone asks for more blocks at `now`, as one does that has such a state
    /// and goes on with those after it.
    pub(in crate::dag::member) const fn goes_on(&mut self, now: Time) {
        if let Some(lent) = &mut self.lent {
            lent.asked = now;
        } else if let Some(asked) = &mut self.asked {
            *asked = now;
        }
    }

    /// The member saved the state at `height` by `now`, if it did: returns up to
    /// which the blocks may go then, if any may that it did not say of before. A
    /// state that nobody takes any more goes too.
    pub(in crate::dag::member) fn passes(
        &mut self,
        height: Option<Height>,
        now: Time,
    ) -> Option<Height> {
        self.look(now);
        self.saved = height.or(self.saved);
        if self.lent.as_ref().is_some_and(Lent::is_recent) {
            return None;
        }
        self.saved.take()
    }

    /// `part` of the state kept at `height`, for `to`, which asks for it at
    /// `now`, if the member hands that over.
    pub(in crate::dag::member) fn part(
        &mut self,
        to: NodeId,
        (height, part): (Height, Part),
        now: Time,
    ) -> Option<Handout> {
        if let Some(lent) = self
            .lent
            .as_mut()
            .filter(|lent| lent.whole.height() == height)
        {
            lent.asked = now;
            let whole = Arc::clone(&lent.whole);
            return Some(Handout { to, whole, part });
        }
        let whole = &self.offered.as_ref()?.whole;
        if whole.height() != height {
            return None;
        }
        self.asked = Some(now);
        let whole = Arc::clone(whole);
        Some(Handout { to, whole, part })
    }
}
