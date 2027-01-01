//! The images a replica holds, for others to have, and the one on its way in.

use std::collections::BTreeSet;
use std::io;

use oleaph_consensus::NodeId;

use super::assembly::{Assembled, Assembly, Offered};
use super::sources::Sources;
use super::{Held, Image, Stage, Transfer};
use crate::log::Base;
use crate::position::{Index, Position, Term, Time};

/// The images a replica holds, and the one it is being sent.
pub(crate) struct Images<I, S> {
    /// That of the core's snapshot, once the replica took or was sent one
    /// since it started.
    held: Option<Held<I>>,
    /// Those before that one that other replicas are taking.
    former: Vec<Held<I>>,
    /// The one a leader is sending it.
    assembly: Assembly<S>,
}

impl<I, S> Default for Images<I, S> {
    fn default() -> Self {
        Self {
            held: None,
            former: Vec::new(),
            assembly: Assembly::default(),
        }
    }
}

/// Where a replica stands as it hears of an image.
pub(crate) struct Here {
    me: NodeId,
    others: BTreeSet<NodeId>,
    term: Term,
    applied: Index,
    now: Time,
}

impl Here {
    /// `me` among `others`, in `term`, with its log applied up to `applied` at
    /// `now`.
    pub(crate) fn new(
        (me, others): (NodeId, BTreeSet<NodeId>),
        term: Term,
        (applied, now): (Index, Time),
    ) -> Self {
        Self {
            me,
            others,
            term,
            applied,
            now,
        }
    }

    /// Who may have the image of the snapshot `base` that `leader` offers. A
    /// new replica knows the members from there alone.
    fn sources(&self, leader: NodeId, base: &Base) -> Sources {
        let named = base.change().map(|(_, named)| named.besides(self.me));
        Sources::new(leader, named.unwrap_or_else(|| self.others.clone()))
    }
}

/// What a transfer comes to.
pub(crate) enum Heard<S> {
    /// The replica is to take its next image there.
    Takes(Index),
    /// The sender, which applied its log up to there, takes none any more.
    Frees(Index),
    /// It sends these, some of an image it holds.
    Serves(Vec<(NodeId, Transfer)>),
    /// It sends these, if there are any.
    Asks(Vec<(NodeId, Transfer)>),
    /// Its machine has all that the image of the snapshot holds, which that
    /// leader offered in its term.
    Has((NodeId, Term), Base),
    /// That image is all in the stage.
    Whole((NodeId, Term), Base, S),
}

impl<I: Image, S: Stage> Images<I, S> {
    /// The bytes of the image it holds, none if it holds none.
    pub(crate) fn size(&self) -> u64 {
        self.held.as_ref().map_or(0, Held::size)
    }

    /// The image it holds of the snapshot that ends at `at`.
    pub(crate) fn at(&self, at: Position) -> Option<&Held<I>> {
        let mut held = self.held.iter().chain(&self.former);
        held.find(|held| held.ends_at(at))
    }

    /// Holds `image` of the snapshot `base`, and no longer the one it held.
    pub(crate) fn renew(&mut self, base: Base, image: I) {
        self.held = Some(Held::new(base, image));
    }

    /// Holds `image` of the snapshot `base`, which takes the place of the last,
    /// whose image others may be taking still.
    pub(crate) fn follow(&mut self, base: Base, image: I) {
        let before = self.held.replace(Held::new(base, image));
        self.former.extend(before);
    }

    /// Lets go of the images before its own but those that end where `awaited`
    /// says.
    pub(crate) fn shed(&mut self, awaited: impl FnOnce() -> Vec<Position>) {
        if !self.former.is_empty() {
            let awaited = awaited();
            let awaits = |former: &Held<I>| awaited.iter().any(|at| former.ends_at(*at));
            self.former.retain(awaits);
        }
    }

    /// Lets go of the image on its way in if the machine holds the log up to
    /// `applied`, where it ends or later.
    pub(crate) fn overtaken(&mut self, applied: Index) -> io::Result<()> {
        self.assembly.overtaken(applied)
    }

    /// Takes `transfer` from another replica, `here`. What is offered goes into
    /// what `stage` makes for an image of that size that ends there.
    pub(crate) fn hear(
        &mut self,
        (from, transfer): (NodeId, Transfer),
        here: &Here,
        stage: impl FnOnce(u64, Index) -> io::Result<S>,
    ) -> io::Result<Heard<S>> {
        let (own, now, in_term) = (self.held.as_ref(), here.now, here.term);
        let assembled = match transfer {
            Transfer::Take { term, at } if term == in_term => return Ok(Heard::Takes(at)),
            Transfer::Free { term, at } if term == in_term => return Ok(Heard::Frees(at)),
            Transfer::Want {
                term,
                at,
                footprint,
                span,
                holds,
            } => {
                let held = self.at(at).filter(|held| held.is_like(footprint));
                let Some(held) = held.filter(|_| term == in_term) else {
                    return Ok(Heard::Asks(vec![(from, Transfer::Lacks { at })]));
                };
                let chunks = held.chunks(term, span, &holds)?.into_iter();
                return Ok(Heard::Serves(chunks.map(|chunk| (from, chunk)).collect()));
            }
            Transfer::Lacks { at } => self.assembly.lacks(from, at, own, now)?,
            Transfer::Offer {
                term,
                base,
                footprint,
                size,
                parts,
            } if term >= in_term => {
                let at = base.last().index();
                if at <= here.applied {
                    return Ok(Heard::Has((from, term), base));
                }
                let sources = here.sources(from, &base);
                let offered = Offered::new((term, base, footprint), size, parts, sources);
                self.assembly
                    .offered(offered, own, || stage(size, at), now)?
            }
            Transfer::Chunk {
                term,
                at,
                after,
                next,
            } if term >= in_term => self.assembly.chunk((from, at), (&after, &next), own, now)?,
            // From before the leader that it knows.
            Transfer::Take { .. }
            | Transfer::Free { .. }
            | Transfer::Offer { .. }
            | Transfer::Chunk { .. } => Assembled::Asks(Vec::new()),
        };
        Ok(match assembled {
            Assembled::Asks(asks) => Heard::Asks(asks),
            // The machine went past it while the chunks came.
            Assembled::Whole {
                leader,
                term,
                base,
                stage: late,
            } if base.last().index() <= here.applied => {
                late.discard()?;
                Heard::Has((leader, term), base)
            }
            Assembled::Whole {
                leader,
                term,
                base,
                stage: whole,
            } => Heard::Whole((leader, term), base, whole),
        })
    }
}
