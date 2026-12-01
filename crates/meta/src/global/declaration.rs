//! What an operator declares of a node it runs: where it stands, and what
//! it runs on.
//!
//! The registry cannot check a declaration yet; it records it with the
//! operator's word, and holds committees to the requirements and the
//! limits on how many members share a place by what operators declare.

use std::fmt;
use std::io::{self, Write};
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::namespace::is_label;

/// The name of a region or a data center: a DNS label, as a namespace
/// name is, such as `ap-northeast-1` or `tokyo-2`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Label(String);

/// Text that is not a [`Label`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error(
    "a region or data center is 1 to 63 lowercase letters, digits and hyphens, \
     starting with a letter and not ending with a hyphen"
)]
pub struct BadLabel;

impl Label {
    /// The label as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let bytes = reader.bytes()?;
        if !is_label(bytes) {
            return Err(DecodeError::Invalid);
        }
        let text = String::from_utf8(bytes.to_vec()).map_err(|_| DecodeError::Invalid)?;
        Ok(Self(text))
    }
}

impl FromStr for Label {
    type Err = BadLabel;

    fn from_str(text: &str) -> Result<Self, BadLabel> {
        if is_label(text.as_bytes()) {
            Ok(Self(text.to_owned()))
        } else {
            Err(BadLabel)
        }
    }
}

impl fmt::Display for Label {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where a node stands: its region, and the data center in it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place {
    region: Label,
    datacenter: Label,
}

impl Place {
    /// Data center `datacenter` of region `region`.
    #[must_use]
    pub const fn new(region: Label, datacenter: Label) -> Self {
        Self { region, datacenter }
    }

    /// The region.
    #[must_use]
    pub const fn region(&self) -> &Label {
        &self.region
    }

    /// The data center.
    #[must_use]
    pub const fn datacenter(&self) -> &Label {
        &self.datacenter
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.region, self.datacenter)
    }
}

/// What a node runs on: its CPU cores, its memory in GiB, and its
/// bandwidth in Mbit/s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Capacity {
    cores: u16,
    memory: u32,
    bandwidth: u32,
}

impl Capacity {
    /// `cores` CPU cores, `memory` GiB of memory, and `bandwidth` Mbit/s.
    #[must_use]
    pub const fn new(cores: u16, memory: u32, bandwidth: u32) -> Self {
        Self {
            cores,
            memory,
            bandwidth,
        }
    }

    /// Its CPU cores.
    #[must_use]
    pub const fn cores(self) -> u16 {
        self.cores
    }

    /// Its memory, in GiB.
    #[must_use]
    pub const fn memory(self) -> u32 {
        self.memory
    }

    /// Its bandwidth, in Mbit/s.
    #[must_use]
    pub const fn bandwidth(self) -> u32 {
        self.bandwidth
    }

    /// Whether it has at least as much as `least` of each.
    #[must_use]
    pub const fn meets(self, least: Self) -> bool {
        self.cores >= least.cores
            && self.memory >= least.memory
            && self.bandwidth >= least.bandwidth
    }

    pub(super) fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.cores.to_le_bytes())?;
        out.write_all(&self.memory.to_le_bytes())?;
        out.write_all(&self.bandwidth.to_le_bytes())
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self::new(reader.read()?, reader.read()?, reader.read()?))
    }
}

impl fmt::Display for Capacity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} cores, {} GiB, {} Mbit/s",
            self.cores, self.memory, self.bandwidth
        )
    }
}

/// What an operator declares of a node: where it stands, and what it
/// runs on.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Declaration {
    place: Place,
    capacity: Capacity,
}

impl Declaration {
    /// A node standing at `place`, running on `capacity`.
    #[must_use]
    pub const fn new(place: Place, capacity: Capacity) -> Self {
        Self { place, capacity }
    }

    /// Where it stands.
    #[must_use]
    pub const fn place(&self) -> &Place {
        &self.place
    }

    /// What it runs on.
    #[must_use]
    pub const fn capacity(&self) -> Capacity {
        self.capacity
    }

    /// Writes the region and the data center, each with its length, then
    /// the cores, `u16`, the memory, `u32`, and the bandwidth, `u32`.
    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_bytes(out, self.place.region.as_str().as_bytes())?;
        put_bytes(out, self.place.datacenter.as_str().as_bytes())?;
        self.capacity.encode(out)
    }

    /// Reads what [`Declaration::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let region = Label::decode(reader)?;
        let datacenter = Label::decode(reader)?;
        let capacity = Capacity::decode(reader)?;
        Ok(Self::new(Place::new(region, datacenter), capacity))
    }
}

impl fmt::Display for Declaration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}, {}", self.place, self.capacity)
    }
}

#[cfg(test)]
mod tests {
    use super::{BadLabel, Capacity, Declaration, Label, Place};

    #[test]
    fn a_declaration_reads_as_its_operator_writes_it() {
        let place = Place::new("tokyo".parse().unwrap(), "tokyo-1".parse().unwrap());
        let capacity = Capacity::new(8, 32, 1000);
        assert_eq!(
            (capacity.cores(), capacity.memory(), capacity.bandwidth()),
            (8, 32, 1000)
        );
        let declared = Declaration::new(place.clone(), capacity);
        assert_eq!((declared.place(), declared.capacity()), (&place, capacity));
        assert_eq!(
            (place.region().as_str(), place.datacenter().to_string()),
            ("tokyo", "tokyo-1".to_owned())
        );
        assert_eq!(
            declared.to_string(),
            "tokyo/tokyo-1, 8 cores, 32 GiB, 1000 Mbit/s"
        );
        for text in ["", "Tokyo", "tokyo-", "1tokyo"] {
            assert_eq!(text.parse::<Label>(), Err(BadLabel), "{text:?}");
        }
    }

    #[test]
    fn a_capacity_meets_the_least_in_each_part() {
        let least = Capacity::new(8, 32, 1000);
        assert!(least.meets(least), "as much");
        for short in [
            Capacity::new(7, 32, 1000),
            Capacity::new(8, 31, 1000),
            Capacity::new(8, 32, 999),
        ] {
            assert!(!short.meets(least), "{short}");
            assert!(least.meets(short), "more than {short}");
        }
    }
}
