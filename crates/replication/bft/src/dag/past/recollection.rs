//! A shard as it was as a second of its clock began, to show others what it held
//! then.

use std::borrow::Cow;
use std::iter::Peekable;

use oleaph_crypto::merkle::Digest;
use oleaph_storage::{self, Packed, Span, Window};

use super::{Replay, Stretch, Unfounded};
use crate::committee::Vouchers;
use crate::dag::Certificate;
use crate::rejection::Fault;
use crate::replica::{Certified, Eve, Grounds, Ledger, Lookback, Tenant, Testimony};
use crate::vertex::Applied;
use crate::view::Time;

/// A replay up to the last state the shard was in before a second began, and on to
/// the next that its committee certified.
#[derive(Debug, Clone)]
pub struct Climb {
    to: Time,
    replay: Replay,
    /// The shard then, once the second began, and as it was as each since did.
    there: Option<(Ledger, Vec<Eve>)>,
    /// What shows the state the committee certified after, and who did.
    word: Option<(Certified, Vouchers)>,
}

impl Climb {
    /// Plays `replay` up to where the second of `to` begins.
    #[must_use]
    pub const fn new(replay: Replay, to: Time) -> Self {
        Self {
            to,
            replay,
            there: None,
            word: None,
        }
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
            self.hear(&mut words)?;
            if self.is_there() {
                return Ok(());
            }
            if passed.height() <= self.replay.height() {
                continue;
            }
            if let Some(eve) = self.replay.eve(passed.time())? {
                match &mut self.there {
                    Some((_, since)) => since.push(eve),
                    there if !Eve::is_due(passed.time(), self.to) => {
                        *there = Some((self.replay.ledger().clone(), Vec::new()));
                    }
                    None => {}
                }
            }
            self.replay.pass(passed)?;
        }
        self.hear(&mut words)
    }

    /// Has the replay [hear](Replay::hear) `words`, and keeps the first that
    /// certifies a state after the second began.
    fn hear<'a>(
        &mut self,
        words: &mut Peekable<impl Iterator<Item = &'a Certificate>>,
    ) -> Result<(), Unfounded> {
        let word = self.replay.hear(words)?;
        if let (Some(word), Some(_), None) = (word, &self.there, &self.word) {
            let ledger = self.replay.ledger();
            // Any proof says what leads back: that of one key is as small as any.
            let first = Window::from(Span::only(&[]));
            let proof = ledger.prove_keys_at(&first, ledger.kv().version())?;
            let vouchers = self.replay.signers(word)?.clone();
            self.word = Some((Certified::new(proof, word.clone()), vouchers));
        }
        Ok(())
    }

    /// Whether it played enough.
    #[must_use]
    pub const fn is_there(&self) -> bool {
        self.word.is_some()
    }

    /// The shard as it was.
    ///
    /// # Errors
    ///
    /// [`Unfounded::Short`] when it did not play enough.
    pub fn finish(self) -> Result<Recollection, Unfounded> {
        let short = Unfounded::Short(self.replay.now().get());
        let (ledger, since) = self.there.ok_or(short.clone())?;
        let word = self.word.ok_or(short)?;
        Ok(Recollection::new(ledger, since, word))
    }
}

/// A shard as it was as a second of its clock began, which may be long ago: what
/// shows another shard what it held then ([`Bygone`](crate::Bygone)).
#[derive(Debug, Clone)]
pub struct Recollection {
    ledger: Ledger,
    lookback: Lookback,
    /// A state its committee certified since.
    later: Certified,
    /// Who did.
    vouchers: Vouchers,
}

impl Recollection {
    /// Of the shard as it was in `ledger` when a second began, and as it was as
    /// each `since` did: `later` shows a state it was in after, which `vouchers`
    /// certified.
    #[must_use]
    pub fn new(ledger: Ledger, since: Vec<Eve>, (later, vouchers): (Certified, Vouchers)) -> Self {
        let eve = Eve::new(ledger.now(), ledger.attested());
        let lookback = Lookback::new(ledger.before(), eve, since);
        Self {
            ledger,
            lookback,
            later,
            vouchers,
        }
    }

    /// The attested root of the state it is of.
    #[must_use]
    pub const fn root(&self) -> Digest {
        self.lookback.root()
    }

    /// What begins to bring `tenant` back from it, and what proves that; no proof
    /// when it did not hold the space.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn begin(&self, tenant: Tenant) -> Result<(Testimony, Option<Grounds>), Fault> {
        let lookback = self.lookback.clone();
        let testimony = Testimony::new(tenant, self.vouchers.clone(), lookback);
        let record = self.proof(&Span::only(&tenant.record()).into())?;
        Ok((testimony, Grounds::new(vec![self.later.clone(), record])))
    }

    /// What proves what it held of `window`, all of it or none.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn show(&self, window: &Window) -> Result<Option<Grounds>, Fault> {
        Ok(Grounds::new(vec![self.proof(window)?]))
    }

    /// A proof against its root, which nobody certified.
    fn proof(&self, window: &Window) -> Result<Certified, Fault> {
        let version = self.ledger.kv().version();
        let proof = self.ledger.prove_keys_at(window, version)?;
        let state = Applied::new(self.ledger.height(), self.root());
        Ok(Certified::new(proof, Certificate::of(state, [])))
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
    pub fn part(&self, digest: oleaph_storage::Digest) -> Option<Packed> {
        self.ledger.part(digest)
    }
}
