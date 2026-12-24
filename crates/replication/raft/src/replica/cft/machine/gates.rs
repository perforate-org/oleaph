//! The writes on the fast path a shard's state applied, by gateway, so
//! that it applies each once: a new leader may take back a write that its
//! snapshot alone holds, which commits it again.
//!
//! A gateway numbers its writes in order and has fewer than [`WINDOW`]
//! of them under way at once, so a write numbered [`WINDOW`] or more
//! below the highest the state applied from that gateway was done or
//! given up long ago: the state counts it as held, and keeps only the
//! numbers within the window. A write a gateway gave up on more lately
//! the state withholds once it applied a write the gateway sent after,
//! and one a leader dropped once it applied the drop: it never applies
//! either.
//!
//! ```text
//! gates = count u32 (gate u64 | top u64 | count u32 seq u64* | count u32 withheld u64*)*
//! ```

use std::collections::{BTreeMap, BTreeSet};

use oleaph_cft::{Fast, FastId, GivenUp};
use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::Applied;
use oleaph_storage::Outcome;

/// How far below a gateway's highest write applied the state keeps the
/// numbers it applied.
pub(crate) const WINDOW: u64 = FastId::WINDOW;

/// The writes applied, by gateway.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Gates(BTreeMap<u64, Gate>);

/// What becomes of a write on the fast path the log commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Passage {
    /// It applies.
    Applies,
    /// The state holds it already.
    Held,
    /// The state withholds it.
    Withheld,
}

/// One gateway's writes applied: the highest number, and those within
/// the window below it; and those it withholds within the window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Gate {
    top: u64,
    seen: BTreeSet<u64>,
    withheld: BTreeSet<u64>,
}

impl Gate {
    fn holds(&self, seq: u64) -> bool {
        seq.saturating_add(WINDOW) <= self.top
            || self.seen.contains(&seq)
            || self.withheld.contains(&seq)
    }

    /// Withholds the writes `seqs` within the window it did not apply.
    fn withhold(&mut self, seqs: impl IntoIterator<Item = u64>) {
        let floor = self.top.saturating_sub(WINDOW);
        let seen = &self.seen;
        self.withheld.extend(
            seqs.into_iter()
                .filter(|seq| *seq >= floor && !seen.contains(seq)),
        );
    }
}

impl Gates {
    /// No writes applied.
    pub(crate) const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// What becomes of `fast`, which commits: whichever it is, the state
    /// withholds from now on what the gateway of `fast` gave up on before
    /// it sent it.
    pub(crate) fn pass(&mut self, fast: &Fast) -> Passage {
        let id = fast.id();
        self.give_up(id.gate(), fast.given_up().clone());
        if self.withholds(id) {
            Passage::Withheld
        } else if self.holds(id) {
            Passage::Held
        } else {
            Passage::Applies
        }
    }

    /// Notes what came of `id`, which applied: the state holds a write
    /// once it committed. One that aborted, or did not fit the shard,
    /// changed nothing, and applies if it comes again.
    pub(crate) fn passed(&mut self, id: FastId, applied: &Applied) {
        if matches!(applied, Applied::Data(Outcome::Committed(_))) {
            let _new = self.admit(id);
        }
    }

    /// Whether the state holds the write `id`.
    pub(crate) fn holds(&self, id: FastId) -> bool {
        self.0
            .get(&id.gate())
            .is_some_and(|gate| gate.holds(id.seq()))
    }

    /// Whether the state withholds the write `id`: its gateway gave up on
    /// it, or a leader dropped it, before it applied.
    fn withholds(&self, id: FastId) -> bool {
        self.0
            .get(&id.gate())
            .is_some_and(|gate| gate.withheld.contains(&id.seq()))
    }

    /// Notes that the state applies `id`, unless it holds it already:
    /// whether it is new.
    pub(super) fn admit(&mut self, id: FastId) -> bool {
        let gate = self.0.entry(id.gate()).or_default();
        if gate.holds(id.seq()) {
            return false;
        }
        let _new = gate.seen.insert(id.seq());
        gate.top = gate.top.max(id.seq());
        let floor = gate.top.saturating_sub(WINDOW);
        gate.seen = gate.seen.split_off(&floor);
        gate.withheld = gate.withheld.split_off(&floor);
        true
    }

    /// Notes that the gateway `gate` gave up on the writes `given_up`: the
    /// state withholds them from now on, so that none applies after,
    /// though a new leader may take one back.
    fn give_up(&mut self, gate: u64, given_up: GivenUp) {
        let mut seqs = given_up.into_iter().peekable();
        if seqs.peek().is_none() {
            return;
        }
        self.0.entry(gate).or_default().withhold(seqs);
    }

    /// Notes that a leader dropped the write `id`: the state withholds it
    /// from now on.
    pub(crate) fn drop_write(&mut self, id: FastId) {
        self.0.entry(id.gate()).or_default().withhold([id.seq()]);
    }

    /// Appends its binary form to `out`.
    pub(crate) fn put(&self, out: &mut Vec<u8>) {
        put_count(out, self.0.len());
        for (
            gate,
            Gate {
                top,
                seen,
                withheld,
            },
        ) in &self.0
        {
            out.extend_from_slice(&gate.to_le_bytes());
            out.extend_from_slice(&top.to_le_bytes());
            put_seqs(out, seen);
            put_seqs(out, withheld);
        }
    }

    /// Reads it off the front of `reader`.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut gates = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let gate: u64 = reader.read()?;
            let top: u64 = reader.read()?;
            let seen = read_seqs(reader)?;
            let withheld = read_seqs(reader)?;
            if gates
                .insert(
                    gate,
                    Gate {
                        top,
                        seen,
                        withheld,
                    },
                )
                .is_some()
            {
                return Err(DecodeError::Invalid);
            }
        }
        Ok(Self(gates))
    }
}

/// Appends a count of `seqs`, and the numbers.
fn put_seqs(out: &mut Vec<u8>, seqs: &BTreeSet<u64>) {
    put_count(out, seqs.len());
    for seq in seqs {
        out.extend_from_slice(&seq.to_le_bytes());
    }
}

/// Reads what [`put_seqs`] wrote.
fn read_seqs(reader: &mut Reader<'_>) -> Result<BTreeSet<u64>, DecodeError> {
    let mut seqs = BTreeSet::new();
    for _ in 0..reader.read::<u32>()? {
        let _new = seqs.insert(reader.read::<u64>()?);
    }
    Ok(seqs)
}

/// A count, which the window and the gateways a shard hears from keep
/// far below `u32::MAX`.
fn put_count(out: &mut Vec<u8>, count: usize) {
    let count = u32::try_from(count).unwrap_or(u32::MAX);
    out.extend_from_slice(&count.to_le_bytes());
}

#[cfg(test)]
mod tests;
