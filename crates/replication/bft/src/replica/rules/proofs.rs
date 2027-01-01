//! What other shards hold, as the proofs that come with a command show it.

use oleaph_crypto::merkle::Digest;
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, End, Span, Version, Window};

use super::grounds::Grounds;
use super::shared::Bygone;
use crate::committee::{Vouchers, Weight};
use crate::replica::certified::{Kept, Keys, Vouched};
use crate::replica::terms::{Heir, Terms};
use crate::vertex::Applied;
use crate::view::Time;

/// The proofs that came with a command, as a shard's [`Rules`](super::Rules)
/// see them: only what a peer the shard believes certified.
#[derive(Debug, Clone, Copy)]
pub struct Proofs<'order> {
    here: ShardId,
    now: Deadline,
    terms: &'order Terms,
    grounds: &'order Grounds,
}

impl<'order> Proofs<'order> {
    /// `grounds`, as shard `here`, on its `terms`, takes them at `now`.
    pub(crate) const fn new(
        (here, terms, now): (ShardId, &'order Terms, Deadline),
        grounds: &'order Grounds,
    ) -> Self {
        Self {
            here,
            now,
            terms,
            grounds,
        }
    }

    /// The shard they are shown to.
    #[must_use]
    pub const fn here(&self) -> ShardId {
        self.here
    }

    /// When they are shown, by the shard's clock.
    #[must_use]
    pub const fn now(&self) -> Deadline {
        self.now
    }

    /// The shard that goes on in place of `shard`, if a quorum of the committee
    /// of the one they are shown to said so.
    #[must_use]
    pub fn heir(&self, shard: ShardId) -> Option<Heir> {
        self.terms.heir(shard)
    }

    /// Whether none came.
    pub(crate) fn is_empty(&self) -> bool {
        self.grounds.proofs().is_empty()
    }

    /// What `shard` held under `key` in the state a proof is of, as the
    /// first proof that shows it does; `None` when none shows it held
    /// anything.
    ///
    /// A proof stays good however old, on the word of a quorum: fewer may
    /// be as many as lost their keys since their epoch ended. The rules
    /// rely on it only for a key whose value never changes or only grows,
    /// or that says itself when it is from.
    #[must_use]
    pub fn value(&self, shard: ShardId, key: &[u8]) -> Option<Vec<u8>> {
        let alone = alone(key)?;
        self.shown(shard, |vouched| {
            let (_, value) = entries(vouched, &alone)?.pop()?;
            Some(value)
        })
    }

    /// What `shard` held under `key`, if anything, in the state the first
    /// proof that shows it is of, and when that state was the shard's.
    pub(super) fn held(&self, shard: ShardId, key: &[u8]) -> Option<(Time, Option<Vec<u8>>)> {
        let alone = alone(key)?;
        self.shown(shard, |vouched| {
            let held = entries(vouched, &alone)?.pop();
            Some((vouched.time(), held.map(|(_, value)| value)))
        })
    }

    /// What `shard` held of `window` in the state a proof is of, as the first
    /// proof that shows all of it does, and that state's version: each key
    /// with its value and how long that lives, also where that is over.
    /// `None` when none shows it.
    ///
    /// It is for keys that change no more from some version on: see
    /// [`Proofs::value`].
    pub(super) fn stored(&self, shard: ShardId, window: &Window) -> Option<(Version, Vec<Kept>)> {
        self.shown(shard, |vouched| {
            let at = vouched.state().ok()?.version();
            Some((at, vouched.stored(at, window).ok()??))
        })
    }

    /// What a shard held under `key` at a moment gone by, as the first proof
    /// shows it that is of a state that passes for that of the moment, which a
    /// quorum of `vouchers` certified: that state, and the value.
    pub(super) fn bygone(
        &self,
        bygone: &Bygone,
        vouchers: &Vouchers,
        key: &[u8],
    ) -> Option<(Applied, Vec<u8>)> {
        let alone = alone(key)?;
        self.grounds.proofs().iter().find_map(|certified| {
            let vouched = certified.open(vouchers, Weight::Quorum).ok()?;
            let state = vouched.state().ok()?;
            if state.shard().id() != bygone.shard() || !bygone.is_of(state.moment()) {
                return None;
            }
            let (_, value) = entries(vouched, &alone)?.pop()?;
            Some((certified.applied(), value))
        })
    }

    /// What a shard held of `window` in the state whose attested root is
    /// `root`, as the first proof that shows all of it does, each key as
    /// [`Proofs::stored`]: who certified the state is no matter, as the root
    /// names all of it.
    pub(super) fn within(&self, root: Digest, window: &Window) -> Option<Vec<Kept>> {
        self.grounds.proofs().iter().find_map(|certified| {
            let vouched = certified.within(root);
            let at = vouched.state().ok()?.version();
            vouched.stored(at, window).ok()?
        })
    }

    /// What `read` finds in the first proof of what `shard` held in which it
    /// finds something.
    fn shown<T>(&self, shard: ShardId, read: impl Fn(Vouched<'_>) -> Option<T>) -> Option<T> {
        let vouchers = self.terms.believes(shard)?;
        self.grounds.proofs().iter().find_map(|certified| {
            if certified.claimed() != shard {
                return None;
            }
            read(certified.open(vouchers, Weight::Quorum).ok()?)
        })
    }
}

/// The window of `key` alone.
fn alone(key: &[u8]) -> Option<Window> {
    Span::new(key, End::Before([key, &[0]].concat())).map(Window::from)
}

/// What `vouched` shows was held of `window`, if it does.
fn entries(vouched: Vouched<'_>, window: &Window) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
    let at = vouched.state().ok()?.version();
    match vouched.keys(at, window).ok()? {
        Keys::Read(entries) => Some(entries),
        Keys::Misrouted(_) | Keys::Unreadable(_) => None,
    }
}
