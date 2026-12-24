//! Forgetting the versions of its keys that no read of a state can see any
//! more: after each command, or once for the several that owe it.

use super::medium::{Due, Forgetting, Reached};
use super::{KvStateOn, Medium, Noted};
use crate::version::Version;

#[expect(
    clippy::multiple_inherent_impl,
    reason = "forgetting stands apart from running commands, in its own file"
)]
impl<M: Medium> KvStateOn<M> {
    /// Forgets the versions that no read can see any more at the version
    /// the state reached, of every key that has some, telling `noted` of
    /// each key as [`KvState::apply_noting`](super::KvState::apply_noting) does.
    ///
    /// # Errors
    ///
    /// When the medium fails: see [`KvStateOn`].
    pub fn forget_owed(&mut self, mut noted: impl FnMut(Noted<'_>)) -> Result<(), M::Error> {
        let forgetting = Forgetting::new(self.forgetting(), self.retention.get());
        self.forget_due(forgetting, &mut noted)
    }

    /// The horizon writes forget behind: the retention's, or the held
    /// version's when that is older.
    pub(super) fn forgetting(&self) -> Version {
        let horizon = self.horizon();
        self.held
            .map_or(horizon, |held| horizon.min(self.retention.horizon(held)))
    }

    /// Forgets the versions behind the horizon of the keys `forgetting`
    /// reached, or of every key when it does not know which those are.
    fn forget_due(
        &mut self,
        forgetting: Forgetting,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<(), M::Error> {
        match self.due.reached(forgetting.lax()) {
            Reached::Keys(keys) => {
                for key in keys {
                    self.forget_key(key, forgetting, noted)?;
                }
            }
            Reached::Unknown => {
                let mut due = Due::none();
                self.keys.sweep(self.version, |key, history| {
                    let (swept, next) = forgetting.sweep(key, history, noted);
                    due.add(key.to_vec(), next);
                    swept
                })?;
                self.due = due;
            }
        }
        Ok(())
    }

    /// Forgets the versions of `key` behind `horizon`, and notes when it
    /// is due next.
    ///
    /// The list of keys due keeps an entry each time a key's due version
    /// moves and drops none of the old ones, so most entries it reaches
    /// for a key written often are stale: the key is due later, under the
    /// entry its last move made. Such a key is left as it is and not noted
    /// again, so that a key has one live entry however often it is
    /// written, and reaching it costs no copy of its versions.
    fn forget_key(
        &mut self,
        key: Vec<u8>,
        forgetting: Forgetting,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<(), M::Error> {
        let next = self.keys.sweep_key(
            &key,
            self.version,
            |history| forgetting.reaches(history.due()),
            |key, history| forgetting.sweep(key, history, noted),
        )?;
        if let Some(due) = next {
            self.due.add(key, due);
        }
        Ok(())
    }
}
