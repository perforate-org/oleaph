//! Playing a shard's heights again, against its committee's word.

use std::io;
use std::iter::Peekable;

use oleaph_storage::{Span, Version, Window};

use super::{Lineage, Passed};
use crate::checkpoint::{ChunkHash, Height, Milestone};
use crate::committee::Vouchers;
use crate::dag::Certificate;
use crate::dag::Inventory;
use crate::order::Docket;
use crate::rejection::{Fault, Rejection};
use crate::replica::{Certified, Eve, Ledger, moment};
use crate::view::{Epoch, Time};

/// Why a record does not give the state it should.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unfounded {
    /// A height does not follow the one played last.
    #[error("height {height} does not follow {after}")]
    Astray {
        /// The height.
        height: u64,
        /// The one played last.
        after: u64,
    },
    /// Nothing shows who decided an epoch.
    #[error("nothing shows who decided {0}")]
    Unknown(Epoch),
    /// A certificate is of another height than the one played last.
    #[error("the certificate is of height {certified}, not {height}")]
    Elsewhere {
        /// The certificate's height.
        certified: u64,
        /// The one played last.
        height: u64,
    },
    /// A certificate is not the committee's.
    #[error(transparent)]
    Forged(#[from] Rejection),
    /// The committee signed another state at the height.
    #[error("the committee signed another state at height {0}")]
    Other(u64),
    /// The record ends before the moment asked for, or nothing in it shows
    /// that no height up to the moment is missing.
    #[error("the record shows nothing past {0} ns")]
    Short(u64),
    /// So much was written since the last certificate that the state no
    /// longer holds all of it: a change in between might not show.
    #[error("no certificate is close enough before height {0}")]
    Loose(u64),
    /// The ledger that plays it failed, whatever the record holds.
    #[error(transparent)]
    Failed(#[from] Fault),
}

/// A ledger played again from a record of the heights it applied.
#[derive(Debug, Clone)]
pub struct Replay {
    ledger: Ledger,
    lineage: Lineage,
    /// The version of the state a certificate last showed, or that it
    /// started from.
    shown: Version,
    /// The state it moved on to, until a certificate shows that the shard
    /// kept it: the state's name does not hold all that the state does.
    started: Option<Milestone>,
    /// The epoch of the last height it applied, if it applied one.
    epoch: Option<Epoch>,
}

impl Replay {
    /// Plays from `ledger`, which the shard's charter founds, whose epochs
    /// are decided as `lineage` says.
    #[must_use]
    pub const fn new(ledger: Ledger, lineage: Lineage) -> Self {
        Self {
            shown: ledger.kv().version(),
            started: None,
            epoch: None,
            ledger,
            lineage,
        }
    }

    /// The same, whose ledger remembers how it was at the moment `to`.
    pub(super) fn watching(self, to: Time) -> Self {
        Self {
            ledger: self.ledger.watching(to),
            ..self
        }
    }

    /// Whether a change it holds is of after the moment `to`.
    pub(super) fn is_past(&self, to: Time) -> bool {
        self.ledger.kv().now() > moment(to)
    }

    /// The ledger before the first change it played that is of after the
    /// moment it watches, if it played one.
    pub(super) fn until(&self) -> Option<&Ledger> {
        self.ledger.until()
    }

    /// Moves on to the state the shard kept at `height`, made of what
    /// `inventory` names, each part of which `part` gives. Nothing shows yet
    /// that it did: the next certificate does.
    ///
    /// # Errors
    ///
    /// When the state is no further than its own, does not decode, or is
    /// not the one `inventory` names, or `part` fails.
    pub fn leap(
        &mut self,
        height: Height,
        inventory: &Inventory,
        part: impl FnMut(&ChunkHash) -> io::Result<Vec<u8>>,
    ) -> io::Result<()> {
        let state = inventory.state(height);
        drop(self.ledger.leap(state, &inventory.haul(part)?)?);
        self.shown = self.ledger.kv().version();
        self.started = Some(state);
        self.epoch = None;
        Ok(())
    }

    /// Applies `passed`, the height after the last one it applied.
    ///
    /// # Errors
    ///
    /// When it is another height, or nothing shows who decided its epoch.
    /// The ledger is then as it was. Or when the ledger fails, which is then
    /// of no use.
    pub fn pass(&mut self, passed: &Passed) -> Result<(), Unfounded> {
        let after = self.ledger.height();
        if after.next() != Some(passed.height) {
            return Err(Unfounded::Astray {
                height: passed.height.get(),
                after: after.get(),
            });
        }
        let vouchers = self.lineage.of(passed.epoch)?;
        let commands = passed.commands.iter().map(Docket::as_bytes);
        self.ledger
            .repass((passed.time, passed.value), commands, passed.kept, vouchers)?;
        self.epoch = Some(passed.epoch);
        Ok(())
    }

    /// Checks that the committee signed the state it reached, as
    /// `certificate` says, and so that every height it applied was the
    /// shard's. One of the state it moved on to is too early: it names the
    /// one kept before.
    ///
    /// # Errors
    ///
    /// Why the certificate does not show it.
    pub fn show(&mut self, certificate: &Certificate) -> Result<(), Unfounded> {
        let height = self.ledger.height();
        let certified = certificate.applied();
        if certified.height() != height {
            return Err(Unfounded::Elsewhere {
                certified: certified.height().get(),
                height: height.get(),
            });
        }
        let _signers = self.signers(certificate)?;
        self.ledger.name()?;
        if self.ledger.attested() != certified.root() {
            return Err(Unfounded::Other(height.get()));
        }
        // The state's name holds every version the state keeps, and those
        // before it no longer; and the one state the shard kept last.
        let kv = self.ledger.kv();
        let whole = kv.retention().readable(kv.version(), self.shown).is_ok();
        let kept = self.ledger.kept();
        if !whole || self.started.is_some_and(|started| started != kept) {
            return Err(Unfounded::Loose(height.get()));
        }
        self.shown = kv.version();
        self.started = None;
        Ok(())
    }

    /// The state it reached, if a second begins before `time`, that of the next
    /// height.
    pub(super) fn eve(&mut self, time: Time) -> Result<Option<Eve>, Unfounded> {
        Ok(self.ledger.eve(time)?)
    }

    /// What shows others the state it is at, which `word` certifies, and who signed
    /// that.
    pub(super) fn certified(&self, word: &Certificate) -> Result<(Certified, Vouchers), Unfounded> {
        // Any proof says what leads back: that of one key is as small as any.
        let first = Window::from(Span::only(&[]));
        let version = self.ledger.kv().version();
        let proof = self.ledger.prove_keys_at(&first, version)?;
        let vouchers = self.signers(word)?.clone();
        Ok((Certified::new(proof, word.clone()), vouchers))
    }

    /// Who signed `certificate`, of the height it is at.
    fn signers(&self, certificate: &Certificate) -> Result<&Vouchers, Unfounded> {
        let height = self.ledger.height().get();
        let epoch = self.epoch.ok_or(Unfounded::Loose(height))?;
        self.lineage.vouched(epoch, certificate)
    }

    /// Checks those of `words` that come next and are of the height it is at,
    /// unless it applied none since it started or moved on to a state, and passes
    /// over those of heights before: the one that showed it, if one did.
    ///
    /// # Errors
    ///
    /// As [`Replay::show`].
    pub fn hear<'a>(
        &mut self,
        words: &mut Peekable<impl Iterator<Item = &'a Certificate>>,
    ) -> Result<Option<&'a Certificate>, Unfounded> {
        let at = self.ledger.height();
        let mut shown = None;
        while let Some(word) = words.next_if(|word| word.applied().height() <= at) {
            if word.applied().height() == at && self.epoch.is_some() {
                self.show(word)?;
                shown = Some(word);
            }
        }
        Ok(shown)
    }

    /// The height it reached.
    #[must_use]
    pub const fn height(&self) -> Height {
        self.ledger.height()
    }

    /// The time of that height.
    pub(super) const fn now(&self) -> Time {
        self.ledger.now()
    }

    /// The ledger, as far as it played.
    #[must_use]
    pub const fn ledger(&self) -> &Ledger {
        &self.ledger
    }
}
