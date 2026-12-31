//! What the members of a committee tell of what their shard changed.
//!
//! Each applied the shard's history as far as it got, and keeps as much of the
//! past as it has room for, so two honest members seldom tell the same. But
//! what committed by some moment is the same on all that know all of it. So
//! they agree up to the latest moment to which enough of them know the same.

use std::collections::BTreeSet;

use oleaph_feed::{Changes, Entry};
use oleaph_shard::Shard;
use oleaph_storage::Deadline;

use crate::{History, Tolerance};

/// What members of a committee told so far of what their shard changed.
#[derive(Debug, Default)]
pub struct Traced {
    changed: Vec<(Shard, Changes)>,
    /// Since when those know all that forgot what was asked for.
    forgotten: Vec<Deadline>,
    /// How many say that the space does not have it kept.
    unkept: usize,
}

impl Traced {
    /// Takes in what one more member told.
    pub fn hear(&mut self, history: History) {
        match history {
            History::Changed { shard, changes } => self.changed.push((shard, changes)),
            History::Forgotten(since) => self.forgotten.push(since),
            History::Unkept => self.unkept = self.unkept.saturating_add(1),
        }
    }

    /// How many members told.
    pub const fn heard(&self) -> usize {
        let knowing = self.changed.len().saturating_add(self.forgotten.len());
        knowing.saturating_add(self.unkept)
    }

    /// What so many of a committee of this `tolerance` tell alike that one of
    /// them is honest, up to the latest moment they do. Not before so many told
    /// that as many of those are honest: they know more than one that lies
    /// makes believe there is.
    #[must_use]
    pub fn agreed(&self, tolerance: Tolerance) -> Option<History> {
        let (strong, weak) = (tolerance.honest_majority(), tolerance.one_honest());
        if self.heard() < strong {
            return None;
        }
        if self.unkept >= weak {
            return Some(History::Unkept);
        }
        let moments: BTreeSet<_> = self.changed.iter().map(|(_, told)| told.until).collect();
        moments.into_iter().rev().find_map(|until| {
            let up_to: Vec<_> = self
                .changed
                .iter()
                .filter(|(_, told)| told.until >= until)
                .map(|(shard, told)| (shard, by(told, until)))
                .collect();
            let alike = |one: &&(&Shard, &[Entry])| up_to.iter().filter(|told| told == one).count();
            let (shard, entries) = up_to.iter().find(|one| alike(one) >= weak)?;
            Some(History::Changed {
                shard: (*shard).clone(),
                changes: Changes::new(entries.to_vec(), until),
            })
        })
    }

    /// Since when so many know all that one of them is honest, if as many
    /// forgot what was asked for: what to go by once all members were asked,
    /// and did not agree on more.
    #[must_use]
    pub fn forgotten(&self, tolerance: Tolerance) -> Option<History> {
        let mut since = self.forgotten.clone();
        since.sort_unstable();
        let last = tolerance.one_honest().checked_sub(1)?;
        since.get(last).copied().map(History::Forgotten)
    }
}

/// Those of `told` that committed by `until`.
fn by(told: &Changes, until: Deadline) -> &[Entry] {
    let count = told.entries.partition_point(|entry| entry.moment <= until);
    told.entries.get(..count).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use oleaph_feed::Act;
    use oleaph_shard::{Epoch, ShardId, SpaceId};
    use oleaph_storage::{End, Span, Version};

    use super::*;

    /// A member that knows what committed by `until`, of what did at `moments`.
    fn knows(moments: &[u64], until: u64) -> History {
        let entries = moments.iter().map(|moment| {
            let key = moment.to_string().into_bytes();
            Entry::new(
                Version::new(*moment),
                at(*moment),
                vec![Act::Removed(key.into())],
            )
        });
        History::Changed {
            shard: shard(),
            changes: Changes::new(entries.collect(), at(until)),
        }
    }

    fn shard() -> Shard {
        let span = Span::new([], End::Unbounded).unwrap();
        Shard::new(SpaceId::DEFAULT, ShardId::new(1), span, Epoch::new(0))
    }

    fn at(moment: u64) -> Deadline {
        Deadline::from_millis(moment)
    }

    /// What a committee of four agrees on when these told.
    fn of_four(told: impl IntoIterator<Item = History>) -> Traced {
        let mut traced = Traced::default();
        told.into_iter().for_each(|history| traced.hear(history));
        traced
    }

    fn four() -> Tolerance {
        Tolerance::of(4).unwrap()
    }

    #[test]
    fn they_agree_as_far_as_two_of_four_know() {
        let told = of_four([knows(&[1, 2, 5], 6), knows(&[1, 2], 4), knows(&[1], 1)]);
        assert_eq!(told.agreed(four()), Some(knows(&[1, 2], 4)));
    }

    //= docs/changes.md#what-it-promises
    //# One that lies can neither make a change up nor hide one.
    #[test]
    fn one_that_lies_neither_adds_nor_hides_a_change() {
        let more = of_four([knows(&[1, 2, 3], 9), knows(&[1, 2], 4), knows(&[1, 2], 3)]);
        assert_eq!(more.agreed(four()), Some(knows(&[1, 2], 3)));
        let less = of_four([knows(&[1], 9), knows(&[1, 2], 4), knows(&[1, 2], 4)]);
        assert_eq!(less.agreed(four()), Some(knows(&[1, 2], 4)));
    }

    #[test]
    fn one_that_knows_nothing_new_does_not_hold_the_others_up() {
        let mut told = of_four([knows(&[], 0), knows(&[1, 2], 4)]);
        assert_eq!(
            told.agreed(four()),
            None,
            "one that lies may be the first to tell"
        );
        told.hear(knows(&[1, 2], 5));
        assert_eq!(told.agreed(four()), Some(knows(&[1, 2], 4)));
    }

    #[test]
    fn what_two_forgot_is_forgotten_only_when_no_two_know_it() {
        let since = |moment| History::Forgotten(at(moment));
        let mut told = of_four([since(3), since(7), knows(&[1, 2], 4)]);
        assert_eq!(told.agreed(four()), None);
        assert_eq!(
            told.forgotten(four()),
            Some(since(7)),
            "two know all since then"
        );
        told.hear(knows(&[1, 2], 4));
        assert_eq!(told.agreed(four()), Some(knows(&[1, 2], 4)));
        assert_eq!(of_four([since(3)]).forgotten(four()), None);
    }

    #[test]
    fn two_of_four_say_that_it_is_not_kept() {
        let told = of_four([History::Unkept, knows(&[1], 1), History::Unkept]);
        assert_eq!(told.agreed(four()), Some(History::Unkept));
    }
}
