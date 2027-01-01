//! A shard as it was at one of its heights, to show others what it held then.

use std::borrow::Cow;

use oleaph_storage::{Deadline, Digest, Packed, Window};

use super::{Replay, Stretch, Unfounded};
use crate::checkpoint::Height;
use crate::committee::Vouchers;
use crate::dag::Certificate;
use crate::rejection::Fault;
use crate::replica::{Certified, Grounds, Ledger, Tenant, Testimony, moment};
use crate::vertex::Applied;

/// A replay up to a height.
#[derive(Debug, Clone)]
pub struct Climb {
    to: Height,
    replay: Replay,
}

impl Climb {
    /// Plays `replay`, which is before `to`, up to the height `to`.
    #[must_use]
    pub const fn new(replay: Replay, to: Height) -> Self {
        Self { to, replay }
    }

    /// Plays `stretch`, or as much of it as it takes: heights it played
    /// already, it passes over.
    ///
    /// # Errors
    ///
    /// As [`Replay::pass`] and [`Replay::show`].
    pub fn play(&mut self, stretch: &Stretch) -> Result<(), Unfounded> {
        let mut words = stretch.words().iter().peekable();
        for passed in stretch.passed() {
            let _shown = self.replay.hear(&mut words)?;
            if self.is_there() {
                return Ok(());
            }
            if passed.height() > self.replay.height() {
                self.replay.pass(passed)?;
            }
        }
        self.replay.hear(&mut words).map(drop)
    }

    /// Whether it is at the height.
    #[must_use]
    pub fn is_there(&self) -> bool {
        self.replay.height() >= self.to
    }

    /// The shard at the height, if `word` shows it.
    ///
    /// # Errors
    ///
    /// [`Unfounded::Short`] when it did not play enough, or as
    /// [`Replay::show`].
    pub fn finish(self, word: &Certificate) -> Result<Recollection, Unfounded> {
        let mut replay = self.ended()?;
        replay.show(word)?;
        let vouchers = replay.signers(word)?.clone();
        Ok(Recollection {
            certificate: word.clone(),
            vouchers: Some(vouchers),
            ledger: replay.into_ledger(),
        })
    }

    /// The shard at the height, if `state`, which is known to be the shard's, is
    /// what it came to: nothing in it says who vouched for that.
    ///
    /// # Errors
    ///
    /// [`Unfounded::Short`] when it did not play enough, [`Unfounded::Other`]
    /// when it is another, or when the ledger fails.
    pub fn finish_at(self, state: Applied) -> Result<Recollection, Unfounded> {
        let mut replay = self.ended()?;
        replay.comes_to(state.root())?;
        Ok(Recollection {
            certificate: Certificate::of(state, []),
            vouchers: None,
            ledger: replay.into_ledger(),
        })
    }

    /// What it played, once that is enough.
    fn ended(self) -> Result<Replay, Unfounded> {
        if self.is_there() {
            Ok(self.replay)
        } else {
            Err(Unfounded::Short(self.replay.now().get()))
        }
    }
}

/// A shard as it was at one of its heights, which may be long ago: what shows
/// another shard what it held then ([`Bygone`](crate::Bygone)).
#[derive(Debug, Clone)]
pub struct Recollection {
    ledger: Ledger,
    /// Of what it is, or a blank one.
    certificate: Certificate,
    /// Who made that.
    vouchers: Option<Vouchers>,
}

impl Recollection {
    /// The state it is of.
    #[must_use]
    pub const fn state(&self) -> Applied {
        self.certificate.applied()
    }

    /// When it was so, by its clock.
    #[must_use]
    pub const fn moment(&self) -> Deadline {
        moment(self.ledger.now())
    }

    /// Who vouches for it, for a shard to bring `tenant` back from it: `None`
    /// when it does not know.
    #[must_use]
    pub fn testimony(&self, tenant: Tenant) -> Option<Testimony> {
        let vouchers = self.vouchers.clone()?;
        Some(Testimony::new(tenant, vouchers))
    }

    /// What proves what it held of `window`, all of it or none.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn show(&self, window: &Window) -> Result<Option<Grounds>, Fault> {
        let version = self.ledger.kv().version();
        let proof = self.ledger.prove_keys_at(window, version)?;
        let one = Certified::new(proof, self.certificate.clone());
        Ok(Grounds::new(vec![one]))
    }

    /// What it held under `key`.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn value(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Fault> {
        let value = self.ledger.kv().get(key)?;
        Ok(value.map(Cow::into_owned))
    }

    /// The body of an app of it, packed.
    #[must_use]
    pub fn part(&self, digest: Digest) -> Option<Packed> {
        self.ledger.part(digest)
    }
}
