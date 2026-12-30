//! The keys whose versions a moving horizon is due to change.
//!
//! A state forgets the versions no readable version sees once the horizon
//! passes them. Walking every key to find them costs as much as the state
//! is large, and stalls the writes behind it; a [`Due`] keeps, for each
//! key with versions to forget, the horizon at which it has some, so that
//! a write visits only the keys the horizon just reached.

use std::num::NonZeroU64;

use oleaph_cow::{Id, Sharing};

use crate::state::medium::versions::{Before, Forgot};
use crate::state::medium::{Medium, Swept};
use crate::state::{Noted, Versions};
use crate::version::Version;

/// When the keys with versions to forget are due: the horizon at which
/// each one has some.
///
/// A key may be listed more than once, and earlier than it is due, as its
/// versions change: visiting it early forgets nothing it should keep, and
/// lists it again when it is due. It is never listed later than it is
/// due, so that a horizon that passed it has visited it.
#[derive(Debug, Clone, Default)]
pub(in crate::state) enum Due {
    /// Not known yet, as for a state read back or put together from keys:
    /// every key is to be visited, once.
    #[default]
    Unknown,
    /// The keys by the horizon at which they are due: a copy of the state
    /// shares them.
    Known(Sharing<Version, Vec<Vec<u8>>>),
}

impl Id for Version {
    fn key(&self) -> impl AsRef<[u8]> {
        self.get().to_be_bytes()
    }

    fn of(key: &[u8]) -> Option<Self> {
        Some(Self::new(u64::from_be_bytes(key.try_into().ok()?)))
    }
}

impl Due {
    /// None due: for a state whose keys have no versions to forget.
    pub(in crate::state) fn none() -> Self {
        Self::Known(Sharing::default())
    }

    /// Notes that `key`, due at `before`, is due at `after` now. A key
    /// that is no longer due stays listed until it is visited.
    pub(in crate::state) fn moved(
        &mut self,
        key: &[u8],
        before: Option<Version>,
        after: Option<Version>,
    ) {
        if let (Self::Known(due), Some(after)) = (self, after)
            && before != Some(after)
        {
            let _listed = due.update(&after, |keys| keys.push(key.to_vec()));
        }
    }

    /// Notes that `key` is due at `at`, taking the key as it is.
    pub(in crate::state) fn add(&mut self, key: Vec<u8>, at: Option<Version>) {
        if let (Self::Known(due), Some(at)) = (self, at) {
            let _listed = due.update(&at, |keys| keys.push(key));
        }
    }

    /// Learns from `keys` which of them are due, if it does not know and they
    /// can tell without a visit to each.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub(in crate::state) fn learn<M: Medium>(&mut self, keys: &M) -> Result<(), M::Error> {
        if matches!(self, Self::Known(_)) {
            return Ok(());
        }
        if let Some(listed) = keys.listed()? {
            *self = Self::none();
            for (key, at) in listed {
                self.add(key, Some(at));
            }
        }
        Ok(())
    }

    /// Forgets the versions of `keys`, none newer than `newest`, behind the
    /// horizon of `forgetting`: of the keys it reached, or of every key when
    /// it is not known which those are. It tells `noted` of each key that
    /// changes.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub(in crate::state) fn forget<M: Medium>(
        &mut self,
        (keys, newest): (&mut M, Version),
        forgetting: Forgetting,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<(), M::Error> {
        self.learn(&*keys)?;
        match self.reached(forgetting.lax()) {
            Reached::Keys(reached) => {
                for key in reached {
                    self.visit((keys, newest), key, forgetting, noted)?;
                }
            }
            Reached::Unknown => {
                let mut due = Self::none();
                keys.sweep(newest, |key, history| {
                    let (swept, next) = forgetting.sweep(key, history, noted);
                    due.add(key.to_vec(), next);
                    swept
                })?;
                *self = due;
            }
        }
        Ok(())
    }

    /// Forgets the versions of `key` behind the horizon, and notes when it
    /// is due next.
    ///
    /// The list keeps an entry each time a key's due version moves and
    /// drops none of the old ones, so most entries it reaches for a key
    /// written often are stale: the key is due later, under the entry its
    /// last move made. Such a key is left as it is and not listed again, so
    /// that a key has one live entry however often it is written, and
    /// reaching it costs no copy of its versions.
    fn visit<M: Medium>(
        &mut self,
        (keys, newest): (&mut M, Version),
        key: Vec<u8>,
        forgetting: Forgetting,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<(), M::Error> {
        let next = keys.sweep_key(
            &key,
            newest,
            |history| forgetting.reaches(history.due()),
            |key, history| forgetting.sweep(key, history, noted),
        )?;
        if let Some(due) = next {
            self.add(key, due);
        }
        Ok(())
    }

    /// Takes the keys due at or behind `horizon`, which are to be visited,
    /// or says it does not know them: [`Reached::Unknown`].
    fn reached(&mut self, horizon: Version) -> Reached {
        let Self::Known(due) = self else {
            return Reached::Unknown;
        };
        let due_then = due.iter().map(|(at, _keys)| at);
        let due_then: Vec<Version> = due_then.take_while(|at| *at <= horizon).collect();
        let reached = due_then.iter().filter_map(|at| due.remove(at));
        Reached::Keys(reached.flatten().collect())
    }

    /// Takes the keys that `forgetting` reaches, for lanes to visit, if there
    /// are at least `few`, which may repeat.
    pub(in crate::state) fn take(&mut self, forgetting: Forgetting, few: usize) -> Vec<Vec<u8>> {
        let Self::Known(due) = self else {
            return Vec::new();
        };
        let reached = due.iter().take_while(|(at, _)| *at <= forgetting.lax());
        let reached = reached.map(|(_, keys)| keys.len());
        if reached.sum::<usize>() < few {
            return Vec::new();
        }
        match self.reached(forgetting.lax()) {
            Reached::Keys(keys) => keys,
            Reached::Unknown => Vec::new(),
        }
    }

    /// Lists `key`, which [was taken](Self::take), to be visited behind the
    /// same horizon.
    pub(in crate::state) fn put(&mut self, key: Vec<u8>, forgetting: Forgetting) {
        self.add(key, Some(forgetting.lax()));
    }

    /// Lists the keys of `other` too.
    pub(in crate::state) fn join(&mut self, other: &Self) {
        let (Self::Known(due), Self::Known(other)) = (self, other) else {
            return;
        };
        for (at, more) in other.iter() {
            let _listed = due.update(&at, |keys| keys.extend_from_slice(more));
        }
    }

    /// Moves the keys at or after `at` into a list of their own, which it
    /// hands back.
    pub(in crate::state) fn split_off(&mut self, at: &[u8]) -> Self {
        let Self::Known(due) = self else {
            return Self::Unknown;
        };
        let mut right = Sharing::default();
        for (version, keys) in due.take(|_, keys| keys.iter().any(|key| key.as_slice() >= at)) {
            let (left, moved): (Vec<_>, Vec<_>) =
                keys.into_iter().partition(|key| key.as_slice() < at);
            if !left.is_empty() {
                let _none = due.insert(&version, left);
            }
            let _none = right.insert(&version, moved);
        }
        Self::Known(right)
    }
}

/// Where a state forgets versions: behind its horizon, once a key's
/// versions are due at or behind a lax horizon a little further back.
///
/// A key written on every version is due on every version. Forgetting its
/// oldest version each time would move every version it keeps, thousands,
/// on each write; waiting until it is due an eighth of the retention back
/// forgets that many at once. Each state of a shard waits alike, so they
/// keep the same versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::state) struct Forgetting {
    horizon: Version,
    lax: Version,
}

impl Forgetting {
    /// Forgetting behind `horizon`, for a state that keeps `kept` versions,
    /// and none behind `floor`, which it waits for no longer: that many
    /// more bytes would stay.
    pub(in crate::state) fn new(horizon: Version, kept: NonZeroU64, floor: Version) -> Self {
        let slack = kept.get() >> 3;
        let lax = Version::new(horizon.get().saturating_sub(slack));
        Self {
            horizon,
            lax: lax.max(floor),
        }
    }

    /// The horizon behind which it forgets.
    pub(in crate::state) const fn horizon(self) -> Version {
        self.horizon
    }

    /// The horizon a key must be due at or behind to be visited.
    const fn lax(self) -> Version {
        self.lax
    }

    /// Whether a key due at `due` is to be visited now.
    pub(in crate::state) fn reaches(self, due: Option<Version>) -> bool {
        due.is_some_and(|due| due <= self.lax)
    }

    /// Forgets what `history`, the versions of `key`, holds behind the
    /// horizon, if it reaches it, telling `noted` of each version it forgets.
    pub(in crate::state) fn forget(
        self,
        key: &[u8],
        history: &mut Versions,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Forgot {
        if !self.reaches(history.due()) {
            return Forgot::Nothing;
        }
        tell(key, history.behind(self.horizon), noted);
        history.forget(self.horizon)
    }

    /// Forgets what `history`, the versions of `key`, holds behind the
    /// horizon, if it reaches it, telling `noted` of each version it forgets,
    /// and of `key` if that changes it: says whether the key stays, and when what stays is due (see
    /// [`Due`]).
    pub(in crate::state) fn sweep(
        self,
        key: &[u8],
        history: &mut Versions,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> (Swept, Option<Version>) {
        if !self.reaches(history.due()) {
            return (Swept::Same, history.due());
        }
        let forgot = self.forget(key, history, noted);
        let swept = if history.is_gone(self.horizon) {
            tell(key, history.until(self.horizon), noted);
            Swept::Gone
        } else if forgot == Forgot::Some {
            Swept::Changed
        } else {
            return (Swept::Same, history.due());
        };
        let left = (swept != Swept::Gone).then_some(&*history);
        noted(Noted::Key(key, left));
        (swept, left.and_then(Versions::due))
    }
}

/// Tells `noted` of `forgotten`, versions of `key` that go.
fn tell(key: &[u8], forgotten: Before<'_>, noted: &mut impl FnMut(Noted<'_>)) {
    for (version, value) in forgotten.after(None) {
        noted(Noted::Forgot(key, version, value.as_deref()));
    }
}

/// The keys a horizon reached: see [`Due::reached`].
#[derive(Debug)]
enum Reached {
    /// Not known: every key is to be visited.
    Unknown,
    /// These keys, which may repeat or have gone.
    Keys(Vec<Vec<u8>>),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(reached: Reached) -> Vec<Vec<u8>> {
        match reached {
            Reached::Keys(keys) => keys,
            Reached::Unknown => panic!("known"),
        }
    }

    #[test]
    fn a_horizon_reaches_the_keys_due_at_or_behind_it() {
        let mut due = Due::none();
        due.add(b"a".to_vec(), Some(Version::new(3)));
        due.add(b"b".to_vec(), Some(Version::new(5)));
        due.add(b"c".to_vec(), Some(Version::new(3)));
        due.add(b"never".to_vec(), None);
        assert!(keys(due.reached(Version::new(2))).is_empty(), "none yet");
        assert_eq!(
            keys(due.reached(Version::new(4))),
            [b"a".to_vec(), b"c".to_vec()]
        );
        assert!(keys(due.reached(Version::new(4))).is_empty(), "taken");
        assert_eq!(keys(due.reached(Version::new(9))), [b"b".to_vec()]);
    }

    #[test]
    fn no_fewer_than_enough_keys_are_taken() {
        let kept = NonZeroU64::new(4096).unwrap();
        let forgetting = Forgetting::new(Version::new(10_000), kept, Version::ZERO);
        let mut due = Due::none();
        due.add(b"a".to_vec(), Some(Version::new(3)));
        due.add(b"b".to_vec(), Some(Version::new(5)));
        due.add(b"later".to_vec(), Some(Version::new(10_000)));
        assert!(due.take(forgetting, 3).is_empty(), "too few");
        assert_eq!(due.take(forgetting, 2), [b"a", b"b"]);
        assert!(due.take(forgetting, 1).is_empty(), "taken");
    }

    #[test]
    fn a_key_is_visited_an_eighth_of_the_retention_late() {
        let kept = NonZeroU64::new(4096).unwrap();
        let forgetting = Forgetting::new(Version::new(10_000), kept, Version::new(9));
        assert_eq!(forgetting.horizon(), Version::new(10_000));
        assert_eq!(forgetting.lax(), Version::new(9488));
        assert!(forgetting.reaches(Some(Version::new(9488))));
        assert!(!forgetting.reaches(Some(Version::new(9489))));
        assert!(!forgetting.reaches(None));
        let few = Forgetting::new(Version::new(3), NonZeroU64::new(7).unwrap(), Version::ZERO);
        assert_eq!(
            few.lax(),
            Version::new(3),
            "a short retention waits not at all"
        );
        let early = Forgetting::new(Version::new(100), kept, Version::ZERO);
        assert_eq!(early.lax(), Version::ZERO, "not behind the first version");
        let full = Forgetting::new(Version::new(10_000), kept, Version::new(9999));
        assert_eq!(full.lax(), Version::new(9999), "not past the floor");
    }

    #[test]
    fn a_key_moves_only_when_its_due_changes() {
        let mut due = Due::none();
        due.moved(b"k", None, Some(Version::new(2)));
        due.moved(b"k", Some(Version::new(2)), Some(Version::new(2)));
        due.moved(b"k", Some(Version::new(2)), None);
        assert_eq!(keys(due.reached(Version::new(2))), [b"k".to_vec()], "once");
        due.moved(b"k", Some(Version::new(2)), Some(Version::new(4)));
        assert_eq!(keys(due.reached(Version::new(9))), [b"k".to_vec()], "again");
    }

    #[test]
    fn an_unknown_list_reaches_every_key() {
        let mut due = Due::Unknown;
        due.add(b"k".to_vec(), Some(Version::new(1)));
        due.moved(b"k", None, Some(Version::new(1)));
        assert!(matches!(due.reached(Version::new(9)), Reached::Unknown));
        assert!(matches!(due.split_off(b"k"), Due::Unknown));
    }

    #[test]
    fn splitting_moves_the_keys_at_or_after_the_cut() {
        let mut due = Due::none();
        due.add(b"a".to_vec(), Some(Version::new(1)));
        due.add(b"m".to_vec(), Some(Version::new(1)));
        due.add(b"z".to_vec(), Some(Version::new(2)));
        let mut right = due.split_off(b"m");
        assert_eq!(keys(due.reached(Version::new(9))), [b"a".to_vec()]);
        assert_eq!(
            keys(right.reached(Version::new(9))),
            [b"m".to_vec(), b"z".to_vec()]
        );
    }
}
