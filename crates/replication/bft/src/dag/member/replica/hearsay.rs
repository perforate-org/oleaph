//! What a member says of the words of apps on whom a key speaks for: of those
//! its own shard's apps gave, and of those its shard takes.

use std::collections::BTreeSet;

use oleaph_consensus::{Replicated as _, Result};
use oleaph_crypto::Word;
use oleaph_shard::Reading;
use oleaph_storage::{Deadline, Fielded};

use super::failures::misrouted;
use super::{Host, Replica};
use crate::committee::Weight;
use crate::replica::{Certified, Claim, Disallowed, leaf};

/// A member that knows of the words of apps.
pub trait Hears {
    /// What an app of the shard says of its `word`, proved to another shard,
    /// once a quorum says so at `moment` or later: `None` when it says nothing
    /// of it, or the replica stops before.
    ///
    /// # Errors
    ///
    /// [`Error::Misrouted`](oleaph_consensus::Error::Misrouted) when the shard
    /// does not hold what it says.
    fn said(
        &self,
        word: &Word,
        moment: Deadline,
    ) -> impl Future<Output = Result<Option<Certified>>> + Send;

    /// Checks that the shard, as far as this member applied it, heard `word`,
    /// and that the space it is for takes the sign-ins of its app.
    ///
    /// # Errors
    ///
    /// Why the shard takes no request under it.
    fn stands(&self, word: &Word) -> std::result::Result<(), Disallowed>;
}

impl<H: Host> Hears for Replica<H> {
    async fn said(&self, word: &Word, moment: Deadline) -> Result<Option<Certified>> {
        let here = self.shard();
        let Some(leaf) = leaf(word, here.space()) else {
            return Ok(None);
        };
        if !here.keys().contains(&leaf) {
            return Err(misrouted(here));
        }
        // Anyone may ask of a word that no app gave.
        let says = |state: Reading<'_, Fielded>| matches!(state.kv().get(&leaf), Ok(Some(_)));
        if !self.holding.read(says) {
            return Ok(None);
        }
        let claim = Claim::Newest(BTreeSet::from([leaf]));
        let attested = self.attested_since(moment).await;
        Ok(attested.and_then(|()| self.certify(&claim, Weight::Quorum)))
    }

    fn stands(&self, word: &Word) -> std::result::Result<(), Disallowed> {
        self.holding.stands(word)
    }
}
