//! What can be followed, whatever its state is kept on.

use oleaph_shard::{Shard, ShardStateOn};
use oleaph_storage::{Abort, Deadline, Keys, Span, Unsettled, Version};

use super::{Followed, Following, Looked};

/// A replica that others follow: they make something of what it holds that is
/// not in the shard's state, and keep that up with it.
///
/// What they make has to come from the state alone, and not from when they
/// looked, if other replicas' followers are to come to the same.
pub trait Followable: Send + Sync {
    /// The shard it is of, as this replica holds it now.
    fn of(&self) -> Shard;

    /// Runs `follow` against the state as this replica applied it, with
    /// the keys of `following` it changed since who follows those last ran it:
    /// [`Followed::Everything`] the first time, and whenever the state was
    /// replaced by another or split since, so that the follower starts over
    /// from the state it gets. Keys are kept from the first call until
    /// [`Self::unfollow`]. The state does not change while `follow` runs.
    fn follow(&self, following: Following, follow: &mut dyn FnMut(&dyn Legible, Followed));

    /// Runs `look` against the state as this replica applied it, which does not
    /// change meanwhile.
    fn look(&self, look: &mut dyn FnMut(&dyn Legible));

    /// Some of the keys of [`Following::Words`] in `span` that have a value in
    /// the state as this replica applied it, whether or not its shard holds
    /// them. A command may apply between two looks.
    ///
    /// # Errors
    ///
    /// When the state cannot be read.
    fn words_in(&self, span: &Span) -> Result<Looked, Unread>;

    /// Stops keeping the keys of `following` this replica changes for a
    /// follower.
    fn unfollow(&self, following: Following);
}

/// What the state is kept on could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the state of the shard could not be read")]
#[expect(clippy::exhaustive_structs, reason = "there is no more to tell")]
pub struct Unread;

/// A state that can be read, whatever it is kept on.
pub trait Legible {
    /// The shard it is of.
    fn shard(&self) -> &Shard;

    /// Its newest version.
    fn version(&self) -> Version;

    /// The moment the last command applied at. Nothing that it holds committed
    /// later.
    fn clock(&self) -> Deadline;

    /// What it holds at `key` now.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Unread>;

    /// Whether it tells what was as of `moment`, where nothing more commits by
    /// `pledged`.
    ///
    /// # Errors
    ///
    /// Why it does not.
    fn settled(&self, moment: Deadline, pledged: Deadline) -> Result<(), Unsettled>;

    /// What it held at `key` as of the first moment of `time`, where nothing more
    /// commits by the second.
    ///
    /// # Errors
    ///
    /// When it cannot be read; the inner error is that of [`Self::settled`].
    fn get_as_of(
        &self,
        key: &[u8],
        time: (Deadline, Deadline),
    ) -> Result<Result<Option<Vec<u8>>, Unsettled>, Unread>;

    /// The transaction that may still commit by `moment` and has to be decided
    /// before it tells what was then.
    fn held_before(&self, moment: Deadline) -> Option<Abort>;
}

impl<M: Keys> Legible for ShardStateOn<M> {
    fn shard(&self) -> &Shard {
        Self::shard(self)
    }

    fn version(&self) -> Version {
        self.kv().version()
    }

    fn clock(&self) -> Deadline {
        self.kv().now()
    }

    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Unread> {
        let kept = self.kv().get(key).map_err(|_| Unread)?;
        Ok(kept.map(std::borrow::Cow::into_owned))
    }

    fn settled(&self, moment: Deadline, pledged: Deadline) -> Result<(), Unsettled> {
        self.kv().as_of_by(moment, pledged).map(drop)
    }

    fn get_as_of(
        &self,
        key: &[u8],
        (moment, pledged): (Deadline, Deadline),
    ) -> Result<Result<Option<Vec<u8>>, Unsettled>, Unread> {
        let then = match self.kv().as_of_by(moment, pledged) {
            Ok(then) => then,
            Err(unsettled) => return Ok(Err(unsettled)),
        };
        let kept = then.get(key).map_err(|_| Unread)?;
        Ok(Ok(kept.map(std::borrow::Cow::into_owned)))
    }

    fn held_before(&self, moment: Deadline) -> Option<Abort> {
        self.kv().held_before(moment)
    }
}
