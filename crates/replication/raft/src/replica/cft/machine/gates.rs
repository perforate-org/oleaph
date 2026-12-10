//! The writes on the fast path a shard's state applied, by gateway, so
//! that it applies each once: a new leader may take back a write that its
//! snapshot alone holds, which commits it again.
//!
//! A gateway numbers its writes in order and has fewer than [`WINDOW`]
//! of them under way at once, so a write numbered [`WINDOW`] or more
//! below the highest the state applied from that gateway was done or
//! given up long ago: the state counts it as held, and keeps only the
//! numbers within the window. A write a gateway gave up on more lately
//! the state holds once it applied a write the gateway sent after.
//!
//! ```text
//! gates = count u32 (gate u64 | top u64 | count u32 seq u64*)*
//! ```

use std::collections::{BTreeMap, BTreeSet};

use oleaph_cft::{FastId, GivenUp};
use oleaph_codec::{DecodeError, Reader};

/// How far below a gateway's highest write applied the state keeps the
/// numbers it applied.
pub(crate) const WINDOW: u64 = FastId::WINDOW;

/// The writes applied, by gateway.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Gates(BTreeMap<u64, Gate>);

/// One gateway's writes applied: the highest number, and those within
/// the window below it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Gate {
    top: u64,
    seen: BTreeSet<u64>,
}

impl Gate {
    fn holds(&self, seq: u64) -> bool {
        seq.saturating_add(WINDOW) <= self.top || self.seen.contains(&seq)
    }
}

impl Gates {
    /// No writes applied.
    pub(crate) const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// Whether the state holds the write `id`.
    pub(crate) fn holds(&self, id: FastId) -> bool {
        self.0
            .get(&id.gate())
            .is_some_and(|gate| gate.holds(id.seq()))
    }

    /// Notes that the state applies `id`, unless it holds it already:
    /// whether it is new.
    pub(crate) fn admit(&mut self, id: FastId) -> bool {
        let gate = self.0.entry(id.gate()).or_default();
        if gate.holds(id.seq()) {
            return false;
        }
        let _new = gate.seen.insert(id.seq());
        gate.top = gate.top.max(id.seq());
        let floor = gate.top.saturating_sub(WINDOW);
        gate.seen = gate.seen.split_off(&floor);
        true
    }

    /// Notes that the gateway `gate` gave up on the writes `given_up`: the
    /// state holds them from now on, so that none applies after, though a
    /// new leader may take one back.
    pub(crate) fn give_up(&mut self, gate: u64, given_up: GivenUp) {
        let mut seqs = given_up.into_iter().peekable();
        if seqs.peek().is_none() {
            return;
        }
        let gate = self.0.entry(gate).or_default();
        let floor = gate.top.saturating_sub(WINDOW);
        gate.seen.extend(seqs.filter(|&seq| seq >= floor));
    }

    /// Appends its binary form to `out`.
    pub(crate) fn put(&self, out: &mut Vec<u8>) {
        put_count(out, self.0.len());
        for (gate, Gate { top, seen }) in &self.0 {
            out.extend_from_slice(&gate.to_le_bytes());
            out.extend_from_slice(&top.to_le_bytes());
            put_count(out, seen.len());
            for seq in seen {
                out.extend_from_slice(&seq.to_le_bytes());
            }
        }
    }

    /// Reads it off the front of `reader`.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut gates = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let gate: u64 = reader.read()?;
            let top: u64 = reader.read()?;
            let mut seen = BTreeSet::new();
            for _ in 0..reader.read::<u32>()? {
                let _new = seen.insert(reader.read::<u64>()?);
            }
            if gates.insert(gate, Gate { top, seen }).is_some() {
                return Err(DecodeError::Invalid);
            }
        }
        Ok(Self(gates))
    }
}

/// A count, which the window and the gateways a shard hears from keep
/// far below `u32::MAX`.
fn put_count(out: &mut Vec<u8>, count: usize) {
    let count = u32::try_from(count).unwrap_or(u32::MAX);
    out.extend_from_slice(&count.to_le_bytes());
}

#[cfg(test)]
mod tests;
