//! The commands of a height that wait to apply together.
//!
//! A command of keys alone need not apply before the next is looked at: what
//! becomes of it shows only in keys and in its receipt. So such commands
//! gather, and apply in several threads at once, before the first that could
//! see what they did, or at the height's end. Calls of apps that ran beside each
//! other ahead of their turn wait in [`Tries`].

use std::collections::BTreeSet;
use std::mem;
use std::vec::IntoIter;

use oleaph_shard::Applied;
use oleaph_storage::{Command, Version};

use self::tries::Hurry;
pub(crate) use self::tries::Tries;
pub(super) use self::trying::Trying;
use super::{Ledger, Settled, telling};
use crate::order::IngressId;
use crate::rejection::Fault;
use crate::replica::imports::moment;
use crate::replica::receipts::Receipt;
use crate::replica::rules::shared::Grown;
use crate::view::Time;

mod running;
mod tries;
mod trying;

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

/// What applies commands that gather.
pub(super) trait Flushes {
    /// Applies the commands that gathered, in several threads, as
    /// [`Ledger::write`] does one, and keeps their receipts: before anything
    /// that goes by what they did.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    fn write_gathered(&mut self) -> Result<(), Fault>;
}

impl Flushes for Ledger {
    fn write_gathered(&mut self) -> Result<(), Fault> {
        let commands = self.group.take();
        let now = moment(self.receipts.now());
        let mut notes = (mem::take(&mut self.touched), Grown::default());
        let on = (&mut self.state, self.hands, &mut self.done);
        let applied = telling::apply_apart(on, (now, commands), &mut notes);
        let grown;
        (self.touched, grown) = notes;
        self.spaces.grew(grown);
        let applied = applied?;
        for ((id, expiry), receipt) in self.group.keep(applied) {
            self.keep(id, expiry, &receipt);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use oleaph_crypto::Principal;
    use oleaph_shard::Applied;
    use oleaph_storage::{Command, Outcome, Version};

    use super::Group;
    use crate::fixture::caller;
    use crate::order::{Ingress, Nonce};
    use crate::view::Time;

    #[test]
    fn a_group_holds_an_ingress_until_its_command_applied() {
        let id = |nonce| {
            let sender = Principal::of(&caller().verifying_key());
            Ingress::new(Time::new(9), Nonce::new([nonce; 16]), sender, Vec::new()).id()
        };
        let mut group = Group::default();
        let version = Version::new(1);
        group.add((id(1), Time::new(9)), (version, Command::Tick));
        assert_eq!([1, 2].map(|nonce| group.holds(id(nonce))), [true, false]);
        assert_eq!(group.take(), [(version, Command::Tick)]);
        let kept = group.keep(vec![Applied::Data(Outcome::Committed(version))]);
        assert_eq!(kept.len(), 1);
        assert!(!group.holds(id(1)));
    }
}
