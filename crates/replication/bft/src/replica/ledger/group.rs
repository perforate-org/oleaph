//! The commands of a height that wait to apply together.
//!
//! A command of keys alone need not apply before the next is looked at: what
//! becomes of it shows only in keys and in its receipt. So such commands
//! gather, and apply in several threads at once, before the first that could
//! see what they did, or at the height's end.

use std::collections::BTreeSet;
use std::vec::IntoIter;

use oleaph_shard::Applied;
use oleaph_storage::{Command, Version};

use super::Settled;
use crate::order::IngressId;
use crate::replica::receipts::Receipt;
use crate::view::Time;

/// Commands of keys alone, each at its version, in the order they came.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Group {
    commands: Vec<(Version, Command)>,
    /// The ingress each came in, and when it expires.
    ingresses: Vec<(IngressId, Time)>,
    ids: BTreeSet<IngressId>,
    /// What became of those that gathered before, at this height.
    applied: Vec<Applied>,
}

impl Group {
    /// Has `command`, which ingress `id` carries, that expires at `expiry`,
    /// wait to apply at `version`.
    pub(super) fn add(&mut self, (id, expiry): (IngressId, Time), at: (Version, Command)) {
        self.commands.push(at);
        self.ingresses.push((id, expiry));
        let _new = self.ids.insert(id);
    }

    /// Whether the command of ingress `id` waits.
    pub(super) fn holds(&self, id: IngressId) -> bool {
        self.ids.contains(&id)
    }

    /// Whether no command waits.
    pub(super) const fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// Takes out the commands that wait, to apply.
    pub(super) fn take(&mut self) -> Vec<(Version, Command)> {
        self.commands.split_off(0)
    }

    /// Keeps `applied`, what became of the commands taken out last, and gives
    /// the receipt of the ingress of each.
    pub(super) fn keep(&mut self, applied: Vec<Applied>) -> Vec<((IngressId, Time), Receipt)> {
        self.ids.clear();
        let receipts = applied.iter().map(Receipt::of);
        let kept = self.ingresses.drain(..).zip(receipts).collect();
        self.applied.extend(applied);
        kept
    }

    /// What becomes of each of a height's commands, all of which applied.
    pub(super) fn settle(&mut self, all: Vec<Becomes>) -> Vec<Settled> {
        let mut applied = self.applied.split_off(0).into_iter();
        let settled = all.into_iter().map(|one| one.settled(&mut applied));
        settled.collect()
    }
}

/// What becomes of a command of a height, as far as is known before those that
/// gathered applied.
pub(super) enum Becomes {
    /// This.
    Known(Settled),
    /// What becomes of the next that gathered.
    Gathered,
    /// These, of each ingress of a batch.
    Batch(Vec<Self>),
}

impl Becomes {
    /// What it is, when `applied` is what became of those that gathered and
    /// were not asked for.
    fn settled(self, applied: &mut IntoIter<Applied>) -> Settled {
        match self {
            Self::Known(settled) => settled,
            // As many applied as gathered.
            Self::Gathered => applied.next().map_or(Settled::Exhausted, Settled::Applied),
            Self::Batch(all) => {
                Settled::Batch(all.into_iter().map(|one| one.settled(applied)).collect())
            }
        }
    }
}

impl From<Settled> for Becomes {
    fn from(settled: Settled) -> Self {
        Self::Known(settled)
    }
}
