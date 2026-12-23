//! What a shard's committee decided, kept apart from its members, and the
//! states it gives when it is played again.
//!
//! A member tells its node of each height it applies ([`Done::passed`]),
//! and of the committee's word for the state the heights made
//! ([`Done::certified`]). Whoever has a state the shard kept, the heights
//! after it and one such word plays them ([`Replay`]) and knows the state
//! as the committee's own: a height left out or added, or changed so that it
//! matters, gives a state the committee did not sign. So one member's record is enough, and nobody
//! needs to believe the member, or whoever kept the record.
//!
//! The committee signs the clock of its ledger too. A certificate of a
//! height whose time is past a moment therefore shows that no height up to
//! the moment is missing: a record cut short, or an old one put in place
//! of a newer, lacks it.
//!
//! [`Done::passed`]: super::Done::passed
//! [`Done::certified`]: super::Done::certified

use std::collections::BTreeMap;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::Version;

use crate::attest::Certificate;
use crate::checkpoint::{Height, Milestone, Succession};
use crate::committee::Vouchers;
use crate::rejection::Rejection;
use crate::replica::Ledger;
use crate::view::{Epoch, Time};
use crate::wire::{put_count, read_count};

/// A height a ledger applied: all it takes to apply it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passed {
    height: Height,
    time: Time,
    epoch: Epoch,
    commands: Vec<Vec<u8>>,
    kept: Option<Milestone>,
}

impl Passed {
    /// The height `height` of time `time`, which the committee of `epoch`
    /// decided to run `commands` in order, and whose state the shard kept
    /// as `kept`, if a checkpoint fell there.
    #[must_use]
    pub(super) const fn new(
        (height, time, epoch): (Height, Time, Epoch),
        commands: Vec<Vec<u8>>,
        kept: Option<Milestone>,
    ) -> Self {
        Self {
            height,
            time,
            epoch,
            commands,
            kept,
        }
    }

    /// The height.
    #[must_use]
    pub const fn height(&self) -> Height {
        self.height
    }

    /// Its time on the ledger's clock.
    #[must_use]
    pub const fn time(&self) -> Time {
        self.time
    }

    /// The epoch whose committee decided it.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// The state the shard kept there, if a checkpoint fell there.
    #[must_use]
    pub const fn kept(&self) -> Option<Milestone> {
        self.kept
    }

    /// Writes the height, its time and its epoch, `u64` each, then `0`, or
    /// `1` and the state kept there, then the commands, each after its
    /// length, after their count, `u32`.
    ///
    /// # Errors
    ///
    /// When a command is too long for its prefix, or `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.height.get().to_le_bytes())?;
        out.write_all(&self.time.get().to_le_bytes())?;
        out.write_all(&self.epoch.get().to_le_bytes())?;
        match self.kept {
            None => out.write_all(&[0])?,
            Some(kept) => {
                out.write_all(&[1])?;
                kept.encode(out)?;
            }
        }
        put_count(out, self.commands.len())?;
        self.commands
            .iter()
            .try_for_each(|command| put_bytes(out, command))
    }

    /// Reads what [`Passed::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early or do not parse.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let place = (
            Height::new(reader.read()?),
            Time::new(reader.read()?),
            Epoch::new(reader.read()?),
        );
        let kept = match reader.read::<u8>()? {
            0 => None,
            1 => Some(Milestone::decode(reader)?),
            _ => return Err(DecodeError::Invalid),
        };
        let count = read_count(reader)?;
        let commands = (0..count).map(|_| Ok(reader.bytes()?.to_vec()));
        let commands = commands.collect::<Result<_, DecodeError>>()?;
        Ok(Self::new(place, commands, kept))
    }
}

/// Who decided each epoch of a shard, each shown by the committee before.
#[derive(Debug, Clone)]
pub struct Lineage {
    first: Epoch,
    each: BTreeMap<Epoch, Vouchers>,
}

impl Lineage {
    /// The epochs of a shard whose first, [`Epoch::FIRST`], `vouchers`
    /// decided.
    #[must_use]
    pub fn new(vouchers: Vouchers) -> Self {
        Self {
            first: Epoch::FIRST,
            each: BTreeMap::from([(Epoch::FIRST, vouchers)]),
        }
    }

    /// Learns of the epoch `succession` began, unless it knows it.
    ///
    /// # Errors
    ///
    /// When the committee of the last epoch it knows did not make it.
    pub fn learn(&mut self, succession: &Succession) -> Result<(), Rejection> {
        let Some((last, vouchers)) = self.each.last_key_value() else {
            return Err(Rejection::Unended(self.first));
        };
        let (epoch, next) = Succession::chain(vouchers, *last, [succession])?;
        let _known = self.each.insert(epoch, next);
        Ok(())
    }

    /// Who decided `epoch`.
    fn of(&self, epoch: Epoch) -> Result<&Vouchers, Unfounded> {
        self.each.get(&epoch).ok_or(Unfounded::Unknown(epoch))
    }

    /// Checks that `certificate`, of a height that `epoch` decided, is that
    /// committee's, or the next one's: the height that ends an epoch leaves
    /// the state the next starts from, and its members say so.
    fn vouched(&self, epoch: Epoch, certificate: &Certificate) -> Result<(), Unfounded> {
        let verify = |by: &Vouchers| Ok(certificate.verify(by.committee(), by.domain())?);
        let next = epoch.next().and_then(|next| self.each.get(&next));
        verify(self.of(epoch)?).or_else(|error| next.map_or(Err(error), verify))
    }
}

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
    /// So much was written since the last certificate that the state no
    /// longer holds all of it: a change in between might not show.
    #[error("no certificate is close enough before height {0}")]
    Loose(u64),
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

    /// Moves on to `encoded`, the state the shard kept at `state`. Nothing
    /// shows yet that it did: the next certificate does.
    ///
    /// # Errors
    ///
    /// When the state is no further than its own, does not decode, or is
    /// not the one `state` names.
    pub fn leap(&mut self, state: Milestone, encoded: &[u8]) -> io::Result<()> {
        drop(self.ledger.leap(state, encoded)?);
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
    /// The ledger is then as it was.
    pub fn pass(&mut self, passed: &Passed) -> Result<(), Unfounded> {
        let after = self.ledger.height();
        if after.next() != Some(passed.height) {
            return Err(Unfounded::Astray {
                height: passed.height.get(),
                after: after.get(),
            });
        }
        let vouchers = self.lineage.of(passed.epoch)?;
        let commands = passed.commands.iter().map(Vec::as_slice);
        self.ledger
            .repass(passed.time, commands, passed.kept, vouchers);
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
        let epoch = self.epoch.ok_or_else(|| Unfounded::Loose(height.get()))?;
        self.lineage.vouched(epoch, certificate)?;
        self.ledger.name();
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

    /// The ledger, as far as it played.
    #[must_use]
    pub const fn ledger(&self) -> &Ledger {
        &self.ledger
    }
}
