//! Rows on their way to pages.

use std::num::NonZeroUsize;

use oleaph_graph::GlobalVertexId;
use oleaph_shares::Lease;

use crate::plan::Slot;
use crate::row::Row;
use crate::row::element::Element;
use crate::run::facts::gathered::weight::Weigh;
use crate::spread::Reached;

/// The most rows that a page begins with.
const MOST: usize = 1 << 16;

/// How many bytes a page is to take, more or less.
const FULL: usize = 1 << 20;

/// Rows that got to a step, some of which are still to go on.
#[derive(Debug)]
pub(super) struct Level {
    left: Left,
    /// How many of those left the next page takes.
    size: usize,
    /// Where they are in the plan.
    reached: Reached,
    /// What they take.
    _lease: Lease,
}

/// What rows came to at the end.
pub(super) enum Made {
    Page(Vec<Row>, Lease),
    /// More than one page is to tell.
    Many(Level),
}

/// What is still to become rows of the answer.
#[derive(Debug)]
struct Left {
    all: Source,
    /// How many of them did.
    taken: usize,
}

#[derive(Debug)]
pub(super) enum Source {
    Rows(Vec<Row>),
    /// A row for each of these, which is in the place.
    Vertices(Slot, Vec<GlobalVertexId>),
}

impl Source {
    /// What they take.
    pub(super) fn weight(&self) -> usize {
        match self {
            Self::Rows(rows) => Weigh::weigh_all(rows),
            Self::Vertices(_, vertices) => size_of_val(vertices.as_slice()),
        }
    }
}

impl Left {
    /// So many of those that are next.
    fn next(&self, count: usize) -> Vec<Row> {
        match &self.all {
            Source::Rows(rows) => rows.iter().skip(self.taken).take(count).cloned().collect(),
            Source::Vertices(slot, vertices) => {
                let next = vertices.iter().skip(self.taken).take(count);
                let row = |vertex: &_| Row::default().with([(*slot, Element::Node(*vertex))]);
                next.map(row).collect()
            }
        }
    }

    const fn count(&self) -> usize {
        let all = match &self.all {
            Source::Rows(rows) => rows.len(),
            Source::Vertices(_, vertices) => vertices.len(),
        };
        all.saturating_sub(self.taken)
    }
}

impl Level {
    /// All of these, which `reached` a step. The first page takes `size` of them.
    pub(super) const fn new(
        all: Source,
        reached: Reached,
        size: NonZeroUsize,
        lease: Lease,
    ) -> Self {
        Self {
            left: Left { all, taken: 0 },
            size: size.get(),
            reached,
            _lease: lease,
        }
    }

    /// The step that they go through next.
    pub(super) const fn at(&self) -> usize {
        self.reached.at()
    }

    /// Whether all of them did.
    pub(super) const fn is_empty(&self) -> bool {
        self.left.count() == 0
    }

    /// Those that the next page takes.
    pub(super) fn next(&self) -> Vec<Row> {
        self.left.next(self.size.min(self.left.count()))
    }

    /// `rows`, some of these, where they are.
    pub(super) const fn reached(&self, rows: Vec<Row>) -> Reached {
        self.reached.with(self.reached.at(), rows)
    }

    /// The next page takes fewer than `count`.
    pub(super) fn shrink(&mut self, count: usize) {
        self.size = count.midpoint(0).max(1);
    }

    /// The next `count` of them came to `rows` at the step after theirs.
    pub(super) fn stepped(
        &mut self,
        count: usize,
        (rows, lease): (Vec<Row>, Lease),
        size: NonZeroUsize,
    ) -> Self {
        self.left.taken = self.left.taken.saturating_add(count);
        let reached = self.reached.with(self.at().saturating_add(1), Vec::new());
        Self::new(Source::Rows(rows), reached, size, lease)
    }

    /// The next `count` of them came to `rows` in the end, after `end` steps.
    pub(super) fn made(
        &mut self,
        count: usize,
        (rows, lease): (Vec<Row>, Lease),
        end: usize,
    ) -> Made {
        self.left.taken = self.left.taken.saturating_add(count);
        let times = Weigh::weigh_all(&rows).div_ceil(FULL);
        if times <= 1 || self.at() == end {
            return Made::Page(rows, lease);
        }
        self.size = part(count, times).get();
        let size = part(rows.len(), times);
        let reached = self.reached.with(end, Vec::new());
        Made::Many(Self::new(Source::Rows(rows), reached, size, lease))
    }

    /// The last page came to an answer of such a `weight`, and the next is to be
    /// as large as one should.
    pub(super) fn told(&mut self, weight: usize) {
        self.size = if weight > FULL {
            part(self.size, weight.div_ceil(FULL)).get()
        } else if weight < FULL.midpoint(0) {
            self.size.saturating_mul(2).min(MOST)
        } else {
            self.size
        };
    }
}

/// One of so many parts of `count`, or one.
fn part(count: usize, times: usize) -> NonZeroUsize {
    let part = count.checked_div(times).and_then(NonZeroUsize::new);
    part.unwrap_or(NonZeroUsize::MIN)
}
