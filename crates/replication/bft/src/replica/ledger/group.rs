//! The commands of a height that wait to apply together.
//!
//! A command of keys alone need not apply before the next is looked at: what
//! becomes of it shows only in keys and in its receipt. So such commands
//! gather, and apply in several threads at once, before the first that could
//! see what they did, or at the height's end. Calls of apps that ran beside each
//! other ahead of their turn wait in [`Tries`] for it, and gather too, and a
//! whole height may run ahead of its decision: see [`rehearsal`].

use std::collections::BTreeSet;
use std::mem;
use std::sync::Arc;
use std::vec::IntoIter;

use oleaph_shard::Applied;
use oleaph_storage::{Call, Coming, Command, Tried, Version};

use self::tries::Hurry;
pub(crate) use self::tries::Tries;
pub(super) use self::trying::Trying;
pub(super) use self::writing::Writing;
use super::Settled;
use crate::order::IngressId;
use crate::replica::rules::calls::of_call;
use crate::view::Time;

pub(super) mod rehearsal;
mod running;
mod tries;
mod trying;
mod writing;

/// A command that waits to apply with others.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Waits {
    /// The ingress it came in, and when that expires.
    ingress: (IngressId, Time),
    version: Version,
    command: Command,
    /// What it came to before its turn, if it is a call that did.
    tried: Option<Arc<Tried>>,
}

/// Commands that show in keys alone, each at its version, in the order they
/// came.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Group {
    waits: Vec<Waits>,
    ids: BTreeSet<IngressId>,
    /// How many of them are calls, and the fuel that those burned at most.
    calls: usize,
    burned: u64,
    /// What became of those that gathered before, at this height.
    applied: Vec<Applied>,
    caution: Caution,
}

/// Whether calls are to apply beside each other: once some strayed, not for as
/// many groups as it was before, twice over, as those after are likely to too.
#[derive(Debug, Clone, Copy, Default)]
struct Caution {
    /// For how many groups the last that strayed has them not.
    last: u32,
    /// For how many more.
    left: u32,
}

/// Always alike: what calls stray from is not of the state.
impl PartialEq for Caution {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for Caution {}

impl Caution {
    /// The most groups it lasts for.
    const MOST: u32 = 64;

    /// Whether the next group may.
    const fn lets(&mut self) -> bool {
        let lets = self.left == 0;
        self.left = self.left.saturating_sub(1);
        lets
    }

    /// Learns that one strayed.
    fn stray(&mut self) {
        self.last = self.last.saturating_mul(2).clamp(1, Self::MOST);
        self.left = self.last;
    }

    /// Learns that none did.
    const fn stand(&mut self) {
        self.last = 0;
    }
}

impl Waits {
    /// Whether it is a call.
    const fn is_call(&self) -> bool {
        self.tried.is_some()
    }

    /// It, to apply beside others, of which a call may have all apply again.
    fn coming(&self) -> (Version, Coming) {
        let coming = self.tried.as_ref().map_or_else(
            || Coming::Command(self.command.clone()),
            |tried| Coming::Tried(Arc::clone(tried)),
        );
        (self.version, coming)
    }

    /// Takes out its command, to apply beside others, none of them a call.
    const fn leave(&mut self) -> (Version, Coming) {
        let command = mem::replace(&mut self.command, Command::Tick);
        (self.version, Coming::Command(command))
    }
}

impl Group {
    /// Has `command`, which ingress `id` carries, that expires at `expiry`,
    /// wait to apply at `version`.
    pub(super) fn add(
        &mut self,
        ingress: (IngressId, Time),
        (version, command): (Version, Command),
    ) {
        let _new = self.ids.insert(ingress.0);
        self.waits.push(Waits {
            ingress,
            version,
            command,
            tried: None,
        });
    }

    /// Has `call` wait so, which was `tried`.
    fn add_tried(
        &mut self,
        ingress: (IngressId, Time),
        (version, call): (Version, Call),
        tried: Tried,
    ) {
        let burned = of_call(tried.burned(), tried.reply().bytes().len());
        self.burned = self.burned.saturating_add(burned);
        self.add(ingress, (version, Command::Call(call)));
        if let Some(last) = self.waits.last_mut() {
            last.tried = Some(Arc::new(tried));
            self.calls = self.calls.saturating_add(1);
        }
    }

    /// Whether the command of ingress `id` waits.
    pub(super) fn holds(&self, id: IngressId) -> bool {
        self.ids.contains(&id)
    }

    /// How many calls wait.
    const fn calls(&self) -> usize {
        self.calls
    }

    /// The fuel that the calls which wait burned at most.
    const fn burned(&self) -> u64 {
        self.burned
    }

    /// Whether calls that waited may apply beside each other, or are to in turn
    /// as others [strayed](Self::learn) of late.
    const fn lets(&mut self) -> bool {
        self.caution.lets()
    }

    /// Learns that of those which applied so these were `left`, as one strayed.
    fn learn(&mut self, left: &[Waits]) {
        if left.is_empty() {
            self.caution.stand();
        } else {
            self.caution.stray();
        }
    }

    /// Takes out the commands that wait, to apply.
    fn take(&mut self) -> Vec<Waits> {
        self.ids.clear();
        self.calls = 0;
        self.burned = 0;
        self.waits.split_off(0)
    }

    /// Keeps `applied`, what became of the commands taken out last.
    fn keep(&mut self, applied: Vec<Applied>) {
        self.applied.extend(applied);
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

#[cfg(test)]
mod tests {
    use std::iter;

    use oleaph_crypto::Principal;
    use oleaph_storage::{Command, Version};

    use super::{Caution, Group};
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
        let taken = group.take();
        assert_eq!(taken.len(), 1);
        assert!(!group.holds(id(1)));
    }

    #[test]
    fn calls_that_stray_wait_for_twice_as_many_groups_each_time() {
        let mut caution = Caution::default();
        let waits = |after: &mut Caution| {
            after.stray();
            iter::from_fn(|| (!after.lets()).then_some(())).count()
        };
        let each: Vec<_> = (0..8).map(|_| waits(&mut caution)).collect();
        assert_eq!(each, [1, 2, 4, 8, 16, 32, 64, 64]);
        assert!(caution.lets());
        caution.stand();
        assert_eq!(waits(&mut caution), 1);
        assert_eq!(caution, Caution::default(), "no part of the state");
    }
}
