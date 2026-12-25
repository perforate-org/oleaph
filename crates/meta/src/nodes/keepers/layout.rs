//! Which keeper keeps which piece of which chunk.
//!
//! The chunks fall into [`Group`]s by the first byte of their names, which
//! spreads them evenly, as a name is a hash. A [`Layout`] is of one [`Code`]
//! and gives each group a row of seats, one for each piece: the keeper at
//! seat `i` of a chunk's group keeps piece `i` of the chunk. So nothing need
//! be recorded of a chunk but its name, and moving a group is one write.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_pieces::Code;

/// The chunks whose names start with one byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Group(u8);

impl Group {
    /// How many there are.
    pub(super) const COUNT: usize = 256;

    /// The group of the chunk whose name is `name`.
    #[must_use]
    pub const fn of(name: &[u8; 32]) -> Self {
        let [first, ..] = name;
        Self(*first)
    }

    /// Every group, in order.
    pub fn all() -> impl Iterator<Item = Self> + Clone {
        (0..=u8::MAX).map(Self)
    }

    /// Where it is among them.
    pub(super) fn at(self) -> usize {
        usize::from(self.0)
    }
}

/// In hexadecimal, as the names of its chunks start.
impl fmt::Display for Group {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02x}", self.0)
    }
}

/// A code, and for each group the keeper of each of its pieces, all
/// different nodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    code: Code,
    /// The seats of each group in turn, [`Code::pieces`] of each.
    seats: Vec<NodeId>,
}

impl Layout {
    /// The code with `keepers` keepers: `None` with too few to outlast the
    /// loss of one and of another before the first was made up for, for
    /// whom the replicas of a chunk's shard keep it whole.
    #[must_use]
    pub const fn code_for(keepers: usize) -> Option<Code> {
        match keepers {
            0..=2 => None,
            // Copies: three nodes cannot do better, and four would keep
            // two pieces of two, as many bytes as two copies, to outlast
            // one loss less.
            3..=5 => Code::new(1, 2),
            6..=8 => Code::new(4, 2),
            9..=13 => Code::new(6, 3),
            _ => Code::new(10, 4),
        }
    }

    /// The layout of `code` with the rows of seats `rows`, one for each
    /// group: `None` when they are not [`Group::COUNT`] of as many
    /// different nodes as the code has pieces.
    pub(super) fn new(code: Code, rows: impl IntoIterator<Item = Vec<NodeId>>) -> Option<Self> {
        let width = usize::from(code.pieces());
        let mut seats = Vec::with_capacity(Group::COUNT.saturating_mul(width));
        for row in rows {
            if row.len() != width || row.iter().collect::<BTreeSet<_>>().len() != width {
                return None;
            }
            seats.extend(row);
        }
        (seats.len() == Group::COUNT.saturating_mul(width)).then_some(Self { code, seats })
    }

    /// Its code.
    #[must_use]
    pub const fn code(&self) -> Code {
        self.code
    }

    /// The keeper of each piece of the chunks of `group`, in the pieces'
    /// order.
    #[must_use]
    pub fn seats(&self, group: Group) -> &[NodeId] {
        let width = usize::from(self.code.pieces());
        let start = group.at().saturating_mul(width);
        self.seats
            .get(start..start.saturating_add(width))
            .unwrap_or_default()
    }

    /// How many seats each keeper that has any has.
    #[must_use]
    pub fn shares(&self) -> BTreeMap<NodeId, usize> {
        let mut shares = BTreeMap::new();
        for node in &self.seats {
            let share: &mut usize = shares.entry(*node).or_default();
            *share = share.saturating_add(1);
        }
        shares
    }

    /// Writes it as `data u8 | spare u8 | count u16 | node u64* | seat
    /// u16*`: the nodes seated, ascending, and for each seat which of them
    /// it is.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&[self.code.data(), self.code.spare()]);
        let nodes: BTreeSet<NodeId> = self.seats.iter().copied().collect();
        let count = u16::try_from(nodes.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for node in &nodes {
            out.extend_from_slice(&node.get().to_le_bytes());
        }
        let at: BTreeMap<NodeId, u16> = nodes.into_iter().zip(0..).collect();
        for seat in &self.seats {
            let seat = at.get(seat).copied().unwrap_or_default();
            out.extend_from_slice(&seat.to_le_bytes());
        }
        Ok(())
    }

    /// Reads what [`Layout::encode`] wrote off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let code = Code::new(reader.read()?, reader.read()?).ok_or(DecodeError::Invalid)?;
        let mut nodes: Vec<NodeId> = Vec::new();
        for _ in 0..reader.read::<u16>()? {
            let node = NodeId::new(reader.read()?);
            if nodes.last().is_some_and(|last| *last >= node) {
                return Err(DecodeError::Invalid);
            }
            nodes.push(node);
        }
        let mut row = || {
            (0..code.pieces())
                .map(|_| {
                    let seat = nodes.get(usize::from(reader.read::<u16>()?));
                    seat.copied().ok_or(DecodeError::Invalid)
                })
                .collect::<Result<Vec<NodeId>, DecodeError>>()
        };
        let rows: Vec<Vec<NodeId>> = Group::all().map(|_| row()).collect::<Result<_, _>>()?;
        Self::new(code, rows).ok_or(DecodeError::Invalid)
    }
}
