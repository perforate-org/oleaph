//! Commands in a row, and what has been answered of them.

use std::collections::VecDeque;
use std::sync::Arc;

use oleaph_doors::Load;

use crate::connection::After;
use crate::connection::plan::{Plan, Read};
use crate::reply::Reply;

/// The most keys and operations a row of commands run together takes:
/// past them, the rest of the row runs as another.
pub(in crate::connection) const MOST_ROW: usize = 256;

/// A command that touches keys and may run beside others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::connection) enum Job {
    /// One that runs together with its neighbours, as one.
    Plan(Plan),
    /// One that runs beside its neighbours, in a round trip of its own.
    Read(Read),
}

impl Job {
    /// How many keys and operations it takes.
    const fn width(&self) -> usize {
        match self {
            Self::Plan(plan) => plan.width(),
            Self::Read(_) => 1,
        }
    }
}

/// What a command was answered. The server's memory counts what the reply
/// holds until this is dropped.
#[derive(Debug)]
pub(crate) struct Answered {
    reply: Reply,
    after: After,
    /// Those of a few commands that ran as one are held together.
    load: Option<Arc<Load>>,
}

impl Answered {
    /// `reply`, which holds what `load` counts.
    pub(in crate::connection) fn holding(reply: Reply, load: &Arc<Load>) -> Self {
        Self {
            reply,
            after: After::Open,
            load: Some(Arc::clone(load)),
        }
    }

    /// `reply`, which holds next to nothing, and whether the connection goes
    /// on `after` it.
    pub(in crate::connection) const fn plain(reply: Reply, after: After) -> Self {
        Self {
            reply,
            after,
            load: None,
        }
    }

    /// The reply.
    pub(crate) const fn reply(&self) -> &Reply {
        &self.reply
    }

    /// Whether the connection goes on after it.
    pub(crate) const fn after(&self) -> After {
        self.after
    }

    /// The reply, whether the connection goes on after it, and what counts
    /// it, to keep until it is sent.
    pub(crate) fn into_parts(self) -> (Reply, After, Option<Arc<Load>>) {
        (self.reply, self.after, self.load)
    }
}

/// A place in a row.
#[derive(Debug)]
enum Slot {
    /// Its command is to run.
    Due(Job),
    /// It ran, and those before it did not all.
    Done(Answered),
}

/// Commands in a row, all of one kind of [`Job`].
#[derive(Debug, Default)]
pub(in crate::connection) struct Row {
    slots: VecDeque<Slot>,
    width: usize,
    /// How many of the first run at once.
    stride: usize,
}

impl Row {
    /// Adds `job`, or gives it back when it cannot run beside the others, or
    /// they are enough.
    pub(in crate::connection) fn push(&mut self, job: Job) -> Result<(), Job> {
        let is_kin = match (self.slots.back(), &job) {
            (None, _) => true,
            (Some(Slot::Due(last)), job) => {
                std::mem::discriminant(last) == std::mem::discriminant(job)
            }
            // It already runs.
            (Some(Slot::Done(_)), _) => false,
        };
        let width = self.width.saturating_add(job.width());
        if !is_kin || (width > MOST_ROW && !self.slots.is_empty()) {
            return Err(job);
        }
        self.slots.push_back(Slot::Due(job));
        self.width = width;
        self.stride = self.slots.len();
        Ok(())
    }

    /// Whether all of it is answered.
    pub(in crate::connection) fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// What was answered to the first of it that ran.
    pub(super) fn done(&mut self) -> Vec<Answered> {
        let mut done = Vec::new();
        while let Some(slot) = self.slots.pop_front() {
            match slot {
                Slot::Done(answered) => done.push(answered),
                due @ Slot::Due(_) => {
                    self.slots.push_front(due);
                    return done;
                }
            }
        }
        self.width = 0;
        done
    }

    /// How many of the first run at once now.
    pub(super) const fn stride(&self) -> usize {
        self.stride
    }

    /// Has no more than `stride` run at once from now on, and one at least.
    pub(super) fn narrow(&mut self, stride: usize) {
        self.stride = self.stride.min(stride).max(1);
    }

    /// Those that are to run now, and where in the row each is.
    pub(super) fn due(&self) -> impl Iterator<Item = (usize, &Job)> {
        let first = self.slots.iter().take(self.stride).enumerate();
        first.filter_map(|(place, slot)| match slot {
            Slot::Due(job) => Some((place, job)),
            Slot::Done(_) => None,
        })
    }

    /// The first that is to run, and where in the row it is.
    pub(super) fn first(&self) -> Option<(usize, Job)> {
        self.due().next().map(|(place, job)| (place, job.clone()))
    }

    /// Notes what those at some places were `answered`.
    pub(super) fn answer_all(&mut self, all: impl IntoIterator<Item = (usize, Answered)>) {
        for (place, answered) in all {
            self.answer(place, answered);
        }
    }

    /// Notes that the one at `place` was `answered`.
    pub(super) fn answer(&mut self, place: usize, answered: Answered) {
        if let Some(slot) = self.slots.get_mut(place) {
            *slot = Slot::Done(answered);
        }
    }
}
