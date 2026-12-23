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

mod replay;
mod rewind;
pub(super) mod trail;

pub use self::replay::{Replay, Unfounded};
pub use self::rewind::Rewind;
pub use self::trail::Trailed;

use std::collections::BTreeMap;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::attest::Certificate;
use crate::checkpoint::{ChunkHash, Height, Manifest, Milestone, Succession};
use crate::committee::Vouchers;
use crate::rejection::Rejection;
use crate::replica::States;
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
    pub(in crate::dag) const fn new(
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

    /// About how many bytes it takes.
    pub(in crate::dag) fn len(&self) -> u64 {
        let commands = self.commands.iter().map(Vec::len);
        let bytes = commands.fold(size_of::<Self>(), usize::saturating_add);
        u64::try_from(bytes).unwrap_or(u64::MAX)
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

/// Heights a member applied one after the other, and certificates that show
/// some of them, or the one before.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stretch {
    passed: Vec<Passed>,
    words: Vec<Certificate>,
}

impl Stretch {
    /// The heights `passed`, and the certificates `words`, each in order.
    #[must_use]
    pub const fn new(passed: Vec<Passed>, words: Vec<Certificate>) -> Self {
        Self { passed, words }
    }

    /// The heights, in order.
    #[must_use]
    pub fn passed(&self) -> &[Passed] {
        &self.passed
    }

    /// The certificates, in the order of their heights.
    #[must_use]
    pub fn words(&self) -> &[Certificate] {
        &self.words
    }

    /// Whether it holds nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.passed.is_empty() && self.words.is_empty()
    }

    /// Writes the heights, then the certificates, each after their count,
    /// `u32`.
    ///
    /// # Errors
    ///
    /// As [`Passed::encode`].
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.passed.len())?;
        self.passed
            .iter()
            .try_for_each(|passed| passed.encode(out))?;
        put_count(out, self.words.len())?;
        self.words.iter().try_for_each(|word| word.encode(out))
    }

    /// Reads what [`Stretch::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early or do not parse.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let passed = (0..read_count(reader)?).map(|_| Passed::decode(reader));
        let passed = passed.collect::<Result<_, _>>()?;
        let words = (0..read_count(reader)?).map(|_| Certificate::decode(reader));
        let words = words.collect::<Result<_, _>>()?;
        Ok(Self::new(passed, words))
    }
}

/// A state a shard kept, by the names of its chunks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    height: Height,
    time: Time,
    manifest: Manifest,
    states: States,
}

impl Picture {
    /// The state kept at the height `height` of time `time`, whose chunks
    /// `manifest` names and `states` holds.
    pub(in crate::dag) const fn new(
        (height, time): (Height, Time),
        manifest: Manifest,
        states: States,
    ) -> Self {
        Self {
            height,
            time,
            manifest,
            states,
        }
    }

    /// The state as the committee names it.
    #[must_use]
    pub fn state(&self) -> Milestone {
        Milestone::new(self.height, self.manifest.root())
    }

    /// The time of its height on the ledger's clock.
    #[must_use]
    pub const fn time(&self) -> Time {
        self.time
    }

    /// The name of each of its chunks, in order.
    #[must_use]
    pub fn chunks(&self) -> &[ChunkHash] {
        self.manifest.chunks()
    }

    /// The chunk `hash` of it, unless the member let go of the state since.
    #[must_use]
    pub fn chunk(&self, hash: &ChunkHash) -> Option<Vec<u8>> {
        self.states.held(hash).ok().flatten()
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
