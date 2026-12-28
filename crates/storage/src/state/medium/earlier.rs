//! A key as a state held it at an earlier version, of which it forgot some.

use std::borrow::Cow;

use super::leaf::{Forgotten, KeyLeaf, Older, Past};
use super::{History, Version};
use crate::state::medium::versions::{Before, Row};

/// A key as a state held it when an earlier version was its newest, put
/// together from what it holds now and the digests of what it forgot since:
/// what proves a read against the state it was.
#[derive(Debug)]
pub struct Earlier<'a> {
    /// What the state holds of the key now.
    now: Option<&'a History<'a>>,
    /// The versions it forgot since, oldest first: all before those it holds.
    gone: Vec<Forgotten>,
    newest: Row<'a>,
    older: Cow<'a, Older>,
}

impl<'a> Earlier<'a> {
    /// The key when `then` was the newest version, that holds `now` and since
    /// then forgot `gone`, oldest first. `older` are its versions before the
    /// newest now, if they are at hand.
    ///
    /// `None` when it held none, or the state forgot the value it had.
    #[must_use]
    pub fn of(
        now: Option<&'a History<'a>>,
        older: Option<&'a Older>,
        mut gone: Vec<Forgotten>,
        then: Version,
    ) -> Option<Self> {
        gone.retain(|forgotten| forgotten.version() <= then);
        let held = now.and_then(|now| now.until(then));
        let (newest, forgotten, rows) = if let Some((newest, rows)) = held {
            (newest, gone.as_slice(), rows)
        } else {
            let (newest, rest) = gone.split_last()?;
            (newest.row()?, rest, Before::default())
        };
        let older = Older::then(older, forgotten, rows);
        Some(Self {
            now,
            gone,
            newest,
            older,
        })
    }

    /// The leaf the key had.
    #[must_use]
    pub fn leaf(&self) -> KeyLeaf<'_> {
        KeyLeaf::over(self.newest.clone(), &self.older)
    }

    /// What the proof of a read at `at` shows beside the leaf, which [looks
    /// back](KeyLeaf::looks_back) for it: `None` when the state forgot the
    /// value it saw.
    #[must_use]
    pub fn past(&self, at: Version) -> Option<Past> {
        let held = self.now.and_then(|now| now.until(at));
        let read = if let Some((read, _)) = held {
            Some(read)
        } else {
            let seen = self
                .gone
                .iter()
                .rfind(|forgotten| forgotten.version() <= at);
            match seen {
                Some(seen) => Some(seen.row()?),
                None => None,
            }
        };
        Some(Past::of(read, &self.older, at))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_crypto::merkle::Digest;
    use proptest::prelude::*;

    use super::super::{Forgotten, Older};
    use super::Earlier;
    use crate::state::medium::versions::Before;
    use crate::state::{History, Versions};
    use crate::version::Version;

    /// What is done to a key: written, or removed, some versions later, and
    /// forgotten but for the last few versions.
    type Step = (u64, Option<Vec<u8>>, Option<u64>);

    fn steps() -> impl Strategy<Value = Vec<Step>> {
        let value = proptest::option::weighted(0.6, proptest::collection::vec(any::<u8>(), 0..9));
        let step = (1..4_u64, value, proptest::option::weighted(0.6, 0..12_u64));
        proptest::collection::vec(step, 1..30)
    }

    /// A key's versions, if there are any, after a step, and what the step
    /// made it forget.
    type Stood = (Option<Versions>, Vec<Forgotten>);

    /// What is forgotten of `rows`.
    fn named(rows: Before<'_>) -> impl Iterator<Item = Forgotten> {
        let rows = rows.after(None).into_iter();
        rows.map(|(version, value)| Forgotten::of(version, value.as_deref()))
    }

    /// `versions` after a state forgot what is behind `horizon`.
    fn forgotten(mut versions: Versions, horizon: Version) -> Stood {
        let mut gone: Vec<_> = named(versions.behind(horizon)).collect();
        let _forgot = versions.forget(horizon);
        if versions.is_gone(horizon) {
            gone.extend(named(versions.until(horizon)));
            return (None, gone);
        }
        (Some(versions), gone)
    }

    /// The key after each of `steps`, and the newest version then.
    fn histories(steps: Vec<Step>) -> Vec<(Version, Stood)> {
        let mut newest = 1;
        let mut held: Option<Versions> = None;
        let mut all = Vec::new();
        for (later, value, kept) in steps {
            newest = later.saturating_add(newest);
            let mut versions = held.take().unwrap_or_default();
            versions.write(Version::new(newest), value.map(Vec::into_boxed_slice));
            let horizon = kept.map_or(0, |kept| newest.saturating_sub(kept));
            let stood = forgotten(versions, Version::new(horizon));
            held.clone_from(&stood.0);
            all.push((Version::new(newest), stood));
        }
        all
    }

    proptest! {
        /// However much is forgotten since, the leaf of an earlier version is
        /// what it was, and a read shows what it saw, unless the value read
        /// is itself forgotten.
        #[test]
        fn a_key_is_shown_as_it_was(steps in steps(), follows in any::<bool>()) {
            let all = histories(steps);
            let mut older = Older::default();
            for (now, (_, (holds_now, _))) in all.iter().enumerate() {
                let history = holds_now.as_ref().map(History::from);
                if let Some(history) = &history {
                    older.fit(history.rows().1);
                }
                let at_hand = history.as_ref().filter(|_| follows).map(|_| &older);
                for (back, (then, (was, _))) in all.iter().enumerate().take(now.saturating_add(1)) {
                    let gone = all[..=now].iter().skip(back).skip(1);
                    let gone = gone.flat_map(|(_, (_, gone))| gone.clone()).collect();
                    let earlier = Earlier::of(history.as_ref(), at_hand, gone, *then);
                    let Some(was) = was else {
                        prop_assert!(earlier.is_none(), "it held nothing");
                        continue;
                    };
                    let holds = |at| history.as_ref().is_some_and(|held| held.until(at).is_some());
                    let value = was.at(*then);
                    prop_assert_eq!(earlier.is_some(), holds(*then) || value.is_none());
                    let Some(earlier) = earlier else { continue };
                    let leaf = earlier.leaf();
                    prop_assert_eq!(leaf.digest(), History::from(was).digest());
                    prop_assert_eq!(Digest::of(&leaf.content()), leaf.digest());
                    for at in (0..=then.get()).map(Version::new) {
                        let past = leaf.looks_back(at).then(|| earlier.past(at));
                        match past {
                            None => prop_assert!(leaf.at(at, None) == Ok(was.at(at).as_deref())),
                            Some(Some(past)) => {
                                prop_assert!(leaf.at(at, Some(&past)) == Ok(was.at(at).as_deref()));
                            }
                            Some(None) => prop_assert!(!holds(at) && was.at(at).is_some()),
                        }
                    }
                }
            }
        }
    }
}
