//! What a call may use as it runs: how many instructions, how much
//! memory, and how large a request and a response.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};

use super::Bodies;
use crate::command::install::{Fuel, ReadFuel};

/// How much memory the call of an app may hold, a whole number of MiB from
/// [`Heap::LEAST`] to [`Heap::MOST`].
///
/// It bounds the linear memories of all the call runs together: the app's,
/// and that of an engine the app carries. Every replica runs a call within
/// the same, its shard's, so all come to the same end.
///
/// Written `128MiB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Heap(u16);

/// Text or bytes that are no [`Heap`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error(
    "the memory of a call is `{}` to `{}`, a whole number of MiB",
    Heap::LEAST,
    Heap::MOST
)]
pub struct BadHeap;

impl Heap {
    /// The least a space may let a call hold: 1 MiB, which holds what
    /// small procedures written in Rust begin with.
    pub const LEAST: Self = Self(1);

    /// A shard's until its space says another: 128 MiB. An Express app
    /// begins with 17 MiB, and took more than 32 MiB to read 4 MiB of JSON
    /// and more than 64 MiB to read 10 MiB; 128 MiB held them all.
    pub const DEFAULT: Self = Self(128);

    /// The most a space may let a call hold: 512 MiB. Every member of
    /// a committee has to have as much for a call, and a node runs as many
    /// calls at once as fit the memory it gives them all.
    pub const MOST: Self = Self(512);

    /// `mebibytes` MiB, if a call may be let hold as much.
    ///
    /// # Errors
    ///
    /// When it is less than [`Heap::LEAST`], or more than [`Heap::MOST`].
    pub const fn new(mebibytes: u16) -> Result<Self, BadHeap> {
        if mebibytes < Self::LEAST.0 || mebibytes > Self::MOST.0 {
            Err(BadHeap)
        } else {
            Ok(Self(mebibytes))
        }
    }

    /// How many MiB.
    #[must_use]
    pub const fn mebibytes(self) -> u16 {
        self.0
    }

    /// How many bytes.
    #[must_use]
    pub fn bytes(self) -> usize {
        usize::from(self.0) << 20
    }

    /// Appends the MiB, 2 bytes little-endian.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0.to_le_bytes());
    }

    /// Reads what [`Heap::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Self::new(reader.read()?).map_err(|_| DecodeError::Invalid)
    }
}

impl Default for Heap {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl FromStr for Heap {
    type Err = BadHeap;

    fn from_str(text: &str) -> Result<Self, BadHeap> {
        let count = text.strip_suffix("MiB").ok_or(BadHeap)?;
        count.parse().map_err(|_| BadHeap).and_then(Self::new)
    }
}

impl fmt::Display for Heap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}MiB", self.0)
    }
}

/// What a call of a script or an app may use on a shard.
///
/// It is the instructions it may run, and those one that only reads may, the
/// memory an app's may hold, and how large the bodies of its requests and
/// responses may be.
///
/// It is its shard's, set by the space, so that every replica runs a
/// call within the same.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Allowance {
    fuel: Fuel,
    read_fuel: ReadFuel,
    heap: Heap,
    bodies: Bodies,
}

impl Allowance {
    /// A shard's until its space says another: the default of each.
    pub const DEFAULT: Self = Self::new(
        Fuel::DEFAULT,
        ReadFuel::DEFAULT,
        Heap::DEFAULT,
        Bodies::DEFAULT,
    );

    /// `fuel` to run, or `read_fuel` where a call only reads, `heap` to
    /// hold, and `bodies` to take and give.
    #[must_use]
    pub const fn new(fuel: Fuel, read_fuel: ReadFuel, heap: Heap, bodies: Bodies) -> Self {
        Self {
            fuel,
            read_fuel,
            heap,
            bodies,
        }
    }

    /// How many instructions a call may run.
    #[must_use]
    pub const fn fuel(self) -> Fuel {
        self.fuel
    }

    /// How many instructions a call that only reads may run where no log
    /// orders it.
    #[must_use]
    pub const fn read_fuel(self) -> ReadFuel {
        self.read_fuel
    }

    /// How much memory a call of an app may hold.
    #[must_use]
    pub const fn heap(self) -> Heap {
        self.heap
    }

    /// How large the bodies of requests and responses may be.
    #[must_use]
    pub const fn bodies(self) -> Bodies {
        self.bodies
    }

    /// The same, but for `fuel` to run.
    #[must_use]
    pub const fn burning(self, fuel: Fuel) -> Self {
        Self { fuel, ..self }
    }

    /// The same, where `burned` of the fuel is gone.
    #[must_use]
    pub(crate) const fn having_burned(self, burned: u64) -> Self {
        self.burning(Fuel::new(self.fuel.get().saturating_sub(burned)))
    }

    /// The same, but for `read_fuel` to run where a call only reads.
    #[must_use]
    pub const fn reading(self, read_fuel: ReadFuel) -> Self {
        Self { read_fuel, ..self }
    }

    /// What a call that only reads may use: the same, but with
    /// [`read_fuel`](Self::read_fuel) to run.
    #[must_use]
    pub(crate) const fn of_read(self) -> Self {
        self.burning(self.read_fuel.fuel())
    }

    /// The same, but for `heap` to hold.
    #[must_use]
    pub const fn holding(self, heap: Heap) -> Self {
        Self { heap, ..self }
    }

    /// The same, but for `bodies` to take and give.
    #[must_use]
    pub const fn exchanging(self, bodies: Bodies) -> Self {
        Self { bodies, ..self }
    }

    /// Appends the fuel, that of reads, the heap, then the bodies.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        self.fuel.encode(out);
        self.read_fuel.encode(out);
        self.heap.encode(out);
        self.bodies.encode(out);
    }

    /// Reads what [`Allowance::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            fuel: Fuel::decode(reader)?,
            read_fuel: ReadFuel::decode(reader)?,
            heap: Heap::decode(reader)?,
            bodies: Bodies::decode(reader)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;

    use super::{Allowance, BadHeap, Heap};
    use crate::command::install::{Bodies, Fuel, ReadFuel};

    #[test]
    fn a_heap_is_a_whole_number_of_mebibytes_within_bounds() {
        let heap: Heap = "64MiB".parse().unwrap();
        assert_eq!((heap.mebibytes(), heap.bytes()), (64, 64 << 20));
        assert_eq!(heap.to_string(), "64MiB");
        for bound in [Heap::LEAST, Heap::DEFAULT, Heap::MOST] {
            assert_eq!(bound.to_string().parse(), Ok(bound), "{bound}");
        }
        for bad in ["", "64", "MiB", "0MiB", "513MiB", "-1MiB", "64 MiB", "1GiB"] {
            assert_eq!(bad.parse::<Heap>(), Err(BadHeap), "{bad}");
        }
        assert_eq!(
            BadHeap.to_string(),
            "the memory of a call is `1MiB` to `512MiB`, a whole number of MiB"
        );
        assert_eq!(Heap::default().mebibytes(), 128, "the default");
    }

    #[test]
    fn an_allowance_reads_back_and_changes_one_part_at_a_time() {
        let heap = Heap::new(300).unwrap();
        let bodies = Bodies::new(3, 5).unwrap();
        let read_fuel = ReadFuel::new(Fuel::new(9)).unwrap();
        let allowance = Allowance::DEFAULT
            .burning(Fuel::new(7))
            .reading(read_fuel)
            .holding(heap)
            .exchanging(bodies);
        assert_eq!(
            allowance,
            Allowance::new(Fuel::new(7), read_fuel, heap, bodies)
        );
        assert_eq!(allowance.read_fuel(), read_fuel);
        assert_eq!(allowance.bodies(), bodies);
        assert_eq!((allowance.fuel(), allowance.heap()), (Fuel::new(7), heap));
        assert_eq!(Allowance::default(), Allowance::DEFAULT);
        let mut bytes = Vec::new();
        allowance.encode(&mut bytes);
        assert_eq!(
            Allowance::decode(&mut Reader::new(&bytes)).unwrap(),
            allowance
        );
        let most = bytes.len() - 6;
        bytes[most..most + 2].copy_from_slice(&513_u16.to_le_bytes());
        assert!(
            Allowance::decode(&mut Reader::new(&bytes)).is_err(),
            "too much"
        );
    }
}
