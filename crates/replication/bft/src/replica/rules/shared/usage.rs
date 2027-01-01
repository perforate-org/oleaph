//! What a space used of the shard it shares, and holds there.

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};

/// Units used in a stretch of the shard's clock, a second or a minute: the
/// last in which any were.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Spent {
    /// How many such stretches came before it.
    stretch: u64,
    units: u64,
}

impl Spent {
    /// As of `stretch`: nothing yet, if that is a later one.
    pub(super) const fn at(self, stretch: u64) -> Self {
        if self.stretch < stretch {
            Self { stretch, units: 0 }
        } else {
            self
        }
    }

    /// As of `stretch`, where each later one takes as many as `each` off: what
    /// a call burned past what was left is so made up for.
    pub(super) const fn worn(self, stretch: u64, each: u64) -> Self {
        let later = stretch.saturating_sub(self.stretch);
        Self {
            stretch: self.stretch.saturating_add(later),
            units: self.units.saturating_sub(each.saturating_mul(later)),
        }
    }

    /// The same, with `units` more.
    pub(super) const fn plus(self, units: u64) -> Self {
        Self {
            units: self.units.saturating_add(units),
            ..self
        }
    }

    /// The units.
    pub(super) const fn units(self) -> u64 {
        self.units
    }

    /// What is left of `most`.
    pub(super) const fn left(self, most: u64) -> u64 {
        most.saturating_sub(self.units)
    }

    /// Writes the stretch, then the units, `u64` each.
    pub(super) fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.stretch.to_le_bytes())?;
        out.write_all(&self.units.to_le_bytes())
    }

    /// Reads what [`Spent::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            stretch: reader.read()?,
            units: reader.read()?,
        })
    }
}

/// What a space used of the shard it shares.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// Of its share, in a second.
    spent: Spent,
    /// Past its share, in a minute.
    past: Spent,
    total: u64,
    stored: Stored,
}

impl Usage {
    /// That of a space opened in `second`: it holds nothing since then.
    pub(super) fn opened(second: u64) -> Self {
        let stored = Stored {
            second,
            ..Stored::default()
        };
        Self {
            stored,
            ..Self::default()
        }
    }

    /// The units it ever used, which it is billed by.
    #[must_use]
    pub const fn total(self) -> u64 {
        self.total
    }

    /// What it holds, and held.
    #[must_use]
    pub const fn stored(self) -> Stored {
        self.stored
    }

    /// The units it used of its share, `each` a second, as of `second`: more
    /// than that is still to be made up for.
    pub(super) const fn spent(self, second: u64, each: u64) -> Spent {
        self.spent.worn(second, each)
    }

    /// The units it used past its share in `minute`.
    pub(super) const fn past(self, minute: u64) -> Spent {
        self.past.at(minute)
    }

    /// The same, once a command used `own` units of its share, which leaves it
    /// at `spent` before that, and `past` more in `minute`.
    pub(super) const fn spending(
        self,
        (spent, own): (Spent, u64),
        (minute, past): (u64, u64),
    ) -> Self {
        Self {
            spent: spent.plus(own),
            past: self.past.at(minute).plus(past),
            total: self.total.saturating_add(own).saturating_add(past),
            ..self
        }
    }

    /// The same, once what it holds grew by `growth` in `second`.
    pub(super) fn grown(self, growth: Growth, second: u64) -> Self {
        Self {
            stored: self.stored.grown(growth, second),
            ..self
        }
    }

    /// The same, once it holds from `second` on what it once `stored`, in place
    /// of what it holds.
    pub(super) fn holding(self, stored: Stored, second: u64) -> Self {
        let held = self.stored.grown(Growth::default(), second);
        let stored = Stored {
            bytes: stored.bytes,
            ..held
        };
        Self { stored, ..self }
    }

    /// Writes what it spent of its share, then past it, then the total,
    /// `u64`, then what it holds.
    pub(super) fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        self.spent.encode(out)?;
        self.past.encode(out)?;
        out.write_all(&self.total.to_le_bytes())?;
        self.stored.encode(out)
    }

    /// Reads what [`Usage::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            spent: Spent::decode(reader)?,
            past: Spent::decode(reader)?,
            total: reader.read()?,
            stored: Stored::decode(reader)?,
        })
    }
}

/// The bytes a space holds, and held: of each of its keys, as the shard
/// keeps it, and its newest value.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stored {
    bytes: u64,
    /// The second in which that was last counted.
    second: u64,
    /// The bytes held in each second until then, added up.
    held: u128,
}

impl Stored {
    /// The bytes it holds.
    #[must_use]
    pub const fn bytes(self) -> u64 {
        self.bytes
    }

    /// The bytes it held in each second before `second` of the shard's clock,
    /// added up: one that held 5 bytes for 3 seconds held 15.
    #[must_use]
    pub fn held(self, second: u64) -> u128 {
        let since = u128::from(self.bytes).saturating_mul(self.since(second).into());
        self.held.saturating_add(since)
    }

    /// How many seconds before `second` that was last counted.
    pub(super) const fn since(self, second: u64) -> u64 {
        second.saturating_sub(self.second)
    }

    /// The same, once it grew by `growth` in `second`.
    fn grown(self, growth: Growth, second: u64) -> Self {
        Self {
            bytes: growth.of(self.bytes),
            second: self.second.max(second),
            held: self.held(second),
        }
    }

    /// Writes the bytes and the second, `u64` each, then the sum, `u128`.
    pub(super) fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.bytes.to_le_bytes())?;
        out.write_all(&self.second.to_le_bytes())?;
        out.write_all(&self.held.to_le_bytes())
    }

    /// Reads what [`Stored::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            bytes: reader.read()?,
            second: reader.read()?,
            held: reader.read()?,
        })
    }
}

/// The bytes put in the keys of a space, and those that went from them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Growth {
    put: u64,
    gone: u64,
}

impl Growth {
    /// By `put` bytes that came, and `gone` that went.
    pub(super) const fn new(put: u64, gone: u64) -> Self {
        Self { put, gone }
    }

    /// What `held` bytes are after it.
    pub(super) const fn of(self, held: u64) -> u64 {
        held.saturating_add(self.put).saturating_sub(self.gone)
    }

    /// The same, and by `more`.
    pub(super) const fn and(self, more: Self) -> Self {
        Self {
            put: self.put.saturating_add(more.put),
            gone: self.gone.saturating_add(more.gone),
        }
    }
}
