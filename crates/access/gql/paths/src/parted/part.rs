//! The parts of a path, and how far along them one is.

use std::fmt::Debug;
use std::hash::Hash;
use std::iter;

use crate::Side;
use crate::held::bytes_of;

/// Whether two ways that differ only in the vertex that ends a part are two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "they are two or one")]
pub enum Told {
    /// They are two.
    Apart,
    /// They are one, as nothing names the vertex or the edges beside it.
    Alike,
}

/// Whether anything is asked of the vertex that ends a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "something is or nothing is")]
pub enum Asked {
    /// Any vertex may end it.
    Nothing,
    /// Whether one may is to be found out.
    Something,
}

/// What the later parts of a way read of the vertex that ended an earlier one.
pub trait Seen: Clone + Ord + Hash {
    /// What two must have in common for one to serve for the other.
    type Like: Debug + Eq + Hash;

    /// What it has in common with all that may serve for it.
    fn like(&self) -> Self::Like;

    /// Whether a way goes on from here with this wherever it does with `other`,
    /// which has as much in common with it as [`Self::like`] says.
    fn serves_for(&self, other: &Self) -> bool;

    /// How many bytes it takes beside itself, which those cloned of it share.
    fn bytes(&self) -> usize;
}

/// Whether a part may end at a vertex.
#[derive(Debug)]
pub(super) enum May<S> {
    Not,
    End,
    /// It may, and the later parts read this of the vertex.
    Leaving(S),
}

/// Some edges of a path one after another, and the vertex they lead to.
#[derive(Debug, Clone, Copy)]
pub struct Part {
    least: usize,
    most: Option<usize>,
    told: Told,
    asked: Asked,
    /// The last part of which something reads the vertex that ends this.
    kept: Option<usize>,
}

impl Part {
    /// Whether no later part reads the vertex at its end.
    pub(super) const fn is_apart(&self) -> bool {
        self.kept.is_none()
    }

    /// At least `least` edges and at most `most`, if there is an end to that.
    #[must_use]
    pub const fn of(least: usize, most: Option<usize>) -> Self {
        Self {
            least,
            most,
            told: Told::Alike,
            asked: Asked::Nothing,
            kept: None,
        }
    }

    /// It, with a vertex at its end of which `told` and `asked` are so.
    #[must_use]
    pub const fn ending(self, told: Told, asked: Asked) -> Self {
        Self {
            told,
            asked,
            ..self
        }
    }

    /// Whether ways that differ in where it ends are two.
    pub(super) fn is_told(self) -> bool {
        self.told == Told::Apart
    }

    /// Whether it is to be found out for a vertex whether it may end there, or
    /// what later parts read of that.
    pub(super) fn is_asked(self) -> bool {
        self.asked == Asked::Something || self.kept.is_some()
    }

    /// It, with a vertex at its end that is still read in the part `until`, which
    /// there is, counted from 0.
    #[must_use]
    pub const fn kept_until(self, until: usize) -> Self {
        Self {
            kept: Some(until),
            ..self
        }
    }
}

/// What of a question is to be answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "all is or a part of it")]
pub enum Read {
    /// All of it.
    All,
    /// What reads no vertex that ended an earlier part: the rest may be so.
    Here,
}

/// A question about a vertex on the way.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct At<V, S> {
    side: Side,
    part: usize,
    vertex: V,
    kept: Vec<(usize, S)>,
    read: Read,
}

impl<V: Copy, S> At<V, S> {
    /// About `vertex` in a way that begins or ends there, as `side` says, or
    /// goes on from there, and of which nothing else is read.
    pub(super) const fn plain(side: Side, part: usize, vertex: V) -> Self {
        Self {
            side,
            part,
            vertex,
            kept: Vec::new(),
            read: Read::All,
        }
    }

    pub(super) fn reading(self, read: Read) -> Self {
        Self { read, ..self }
    }

    /// Whether it is one that a way answers which is gone against the ways.
    pub(super) fn is_plain(&self) -> bool {
        self.read == Read::All && self.kept.is_empty()
    }

    /// What of it is to be answered.
    #[must_use]
    pub const fn read(&self) -> Read {
        self.read
    }

    /// Which way edges are taken there: those of a search from the end of the
    /// ways are taken against the ways.
    #[must_use]
    pub const fn side(&self) -> Side {
        self.side
    }

    /// How many bytes it takes beside itself, but for what is read.
    pub(super) const fn beside(&self) -> usize {
        bytes_of::<(usize, S)>(self.kept.len())
    }

    /// The part it is about, counted from 0.
    #[must_use]
    pub const fn part(&self) -> usize {
        self.part
    }

    /// The vertex it is about.
    #[must_use]
    pub const fn vertex(&self) -> V {
        self.vertex
    }

    /// What is read of the vertices that ended earlier parts, each beside its
    /// part, of those that are still read.
    #[must_use]
    pub fn kept(&self) -> &[(usize, S)] {
        &self.kept
    }
}

/// The part that a way is in, the edges it has of that, and what is in common of
/// what it left there.
pub(super) type Like<S> = (usize, usize, Vec<<S as Seen>::Like>);

/// How far along the parts a way is.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct Along<S> {
    /// The part it is in; as many as there are once it is whole.
    part: usize,
    /// The edges it has of that, or as many as are needed where more make no
    /// difference.
    taken: usize,
    kept: Vec<(usize, S)>,
}

impl<S: Clone> Along<S> {
    /// Before the first part.
    pub(super) const fn begun() -> Self {
        Self {
            part: 0,
            taken: 0,
            kept: Vec::new(),
        }
    }

    pub(super) const fn part(&self) -> usize {
        self.part
    }

    /// How many bytes it takes, but for what is read.
    pub(super) const fn bytes(&self) -> usize {
        bytes_of::<(usize, S)>(self.kept.len()).saturating_add(size_of::<Self>())
    }

    /// The question about `vertex` for one so far along.
    pub(super) fn at<V>(&self, vertex: V) -> At<V, S> {
        At {
            side: Side::Begin,
            part: self.part,
            vertex,
            kept: self.kept.clone(),
            read: Read::All,
        }
    }

    /// Whether a way that is so far may go on wherever one may that is as far as
    /// `other`, which it is [`Self::like`].
    pub(super) fn serves_for(&self, other: &Self) -> bool
    where
        S: Seen,
    {
        let mut each = self.kept.iter().zip(&other.kept);
        each.all(|((_, one), (_, its))| one.serves_for(its))
    }

    /// What it has in common with all that may serve for it.
    pub(super) fn like(&self) -> Like<S>
    where
        S: Seen,
    {
        let seen = self.kept.iter().map(|(_, seen)| seen.like());
        (self.part, self.taken, seen.collect())
    }

    /// It, whatever ended the earlier parts.
    pub(super) const fn loose(&self) -> Self {
        Self {
            part: self.part,
            taken: self.taken,
            kept: Vec::new(),
        }
    }
}

/// The parts of a path in order.
#[derive(Debug, Clone)]
pub(super) struct Parts(Vec<Part>);

impl Parts {
    pub(super) fn of(parts: impl IntoIterator<Item = Part>) -> Self {
        let mut parts: Vec<_> = parts.into_iter().collect();
        if let Some(last) = parts.last_mut() {
            // It ends where the way does, whichever that is.
            last.told = Told::Alike;
        }
        Self(parts)
    }

    /// The parts of the same paths the other way round, each of which ends
    /// where the one before it did.
    pub(super) fn reversed(&self) -> Self {
        let before = self.0.iter().map(|part| part.asked);
        let before = iter::once(Asked::Nothing).chain(before);
        let parts = self.0.iter().zip(before);
        let parts = parts.map(|(part, asked)| Part { asked, ..*part });
        let mut parts: Vec<_> = parts.collect();
        parts.reverse();
        Self(parts)
    }

    /// The same parts, of which none reads where another ended.
    pub(super) fn loose(&self) -> Self {
        let parts = self.0.iter();
        Self(
            parts
                .map(|part| Part {
                    kept: None,
                    ..*part
                })
                .collect(),
        )
    }

    /// What can be answered of each part whatever ended those before it.
    pub(super) fn read(&self) -> Vec<Read> {
        let all = (0..self.0.len()).map(|nth| {
            let mut before = self.0.iter().take(nth);
            if before.any(|part| part.kept.is_some_and(|until| until >= nth)) {
                Read::Here
            } else {
                Read::All
            }
        });
        all.collect()
    }

    pub(super) const fn len(&self) -> usize {
        self.0.len()
    }

    /// The last of them.
    pub(super) fn last(&self) -> Option<Part> {
        self.0.last().copied()
    }

    /// Whether one so far along as `ahead`, and one that came to the same
    /// vertex from the other end and is so far as `back`, are one path.
    pub(super) fn join<S>(&self, ahead: &Along<S>, back: &Along<S>) -> bool {
        let Some(part) = self.0.get(ahead.part) else {
            return false;
        };
        let taken = ahead.taken.saturating_add(back.taken);
        let is_same = ahead.part.saturating_add(back.part).saturating_add(1) == self.0.len();
        is_same && taken >= part.least && part.most.is_none_or(|most| taken <= most)
    }

    /// Being through with all parts.
    pub(super) const fn whole<S>(&self) -> Along<S> {
        Along {
            part: self.0.len(),
            taken: 0,
            kept: Vec::new(),
        }
    }

    /// Whether one so far `along` has all parts.
    pub(super) const fn is_whole<S>(&self, along: &Along<S>) -> bool {
        along.part >= self.0.len()
    }

    /// In how many ways one so far along was told apart from others by where
    /// parts ended.
    pub(super) fn told_before<S>(&self, along: &Along<S>) -> usize {
        let before = self.0.iter().take(along.part);
        before.filter(|part| part.is_told()).count()
    }

    /// `along` one edge more, if its part may have that.
    pub(super) fn further<S: Clone>(&self, along: &Along<S>) -> Option<Along<S>> {
        let part = self.0.get(along.part)?;
        let taken = along.taken.saturating_add(1);
        let taken = match part.most {
            Some(most) if taken > most => return None,
            Some(_) => taken,
            None => taken.min(part.least),
        };
        Some(Along {
            taken,
            ..along.clone()
        })
    }

    /// `along` once its part ends where that leaves `seen` for later ones, with
    /// that part; `None` if it is too short to end.
    pub(super) fn ended<S: Clone>(
        &self,
        along: &Along<S>,
        seen: Option<S>,
    ) -> Option<(Along<S>, Part)> {
        let part = self.0.get(along.part)?;
        if along.taken < part.least {
            return None;
        }
        let next = along.part.saturating_add(1);
        let is_read = |of: usize| {
            let until = self.0.get(of).and_then(|earlier| earlier.kept);
            until.is_some_and(|until| until >= next)
        };
        let kept = along.kept.iter().cloned();
        let kept = kept.chain(seen.map(|seen| (along.part, seen)));
        let ended = Along {
            part: next,
            taken: 0,
            kept: kept.filter(|(of, _)| is_read(*of)).collect(),
        };
        Some((ended, *part))
    }

    /// `along`, and what it comes to where it is as parts end there at once, for
    /// as long as they `may`, which is told the part and how far along it was.
    pub(super) fn ending<S: Clone>(
        &self,
        along: Along<S>,
        mut may: impl FnMut(&Along<S>, Part) -> May<S>,
    ) -> Vec<Along<S>> {
        let next = |last: &Along<S>| {
            let (_, part) = self.ended(last, None)?;
            let seen = match may(last, part) {
                May::Not => return None,
                May::End => None,
                May::Leaving(seen) => Some(seen),
            };
            self.ended(last, seen).map(|(ended, _)| ended)
        };
        iter::successors(Some(along), next).collect()
    }
}
