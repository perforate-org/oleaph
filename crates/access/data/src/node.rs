//! What names a node of a namespace's graph.

use std::fmt;

use crate::error::Malformed;
use crate::key::{KeyPart, KeyReader};

/// A node of a namespace's graph: the partition it lives in and its
/// number there. It never changes while the node lives.
///
/// It is a [`KeyPart`], so what a program keeps about its nodes is a map
/// of them: `Map<NodeId, Profile>`. As a key it takes 8 bytes: two zero
/// bytes, which a later format may give meaning, then the partition and
/// the number, big-endian.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId {
    partition: u16,
    index: u32,
}

impl NodeId {
    /// Node `index` of partition `partition`.
    #[must_use]
    pub const fn new(partition: u16, index: u32) -> Self {
        Self { partition, index }
    }

    /// The partition it lives in.
    #[must_use]
    pub const fn partition(self) -> u16 {
        self.partition
    }

    /// Its number in its partition.
    #[must_use]
    pub const fn index(self) -> u32 {
        self.index
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.partition, self.index)
    }
}

impl KeyPart for NodeId {
    fn put(&self, out: &mut Vec<u8>) {
        0_u16.put(out);
        self.partition.put(out);
        self.index.put(out);
    }

    fn read(reader: &mut KeyReader<'_>) -> Result<Self, Malformed> {
        if u16::read(reader)? != 0 {
            return Err(Malformed::Node);
        }
        Ok(Self::new(u16::read(reader)?, u32::read(reader)?))
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::NodeId;
    use crate::error::Malformed;
    use crate::key::Key as _;

    fn encoded(node: NodeId) -> Vec<u8> {
        let mut bytes = Vec::new();
        node.encode(&mut bytes);
        bytes
    }

    proptest! {
        #[test]
        fn a_node_reads_back_and_sorts_as_its_key(a: (u16, u32), b: (u16, u32)) {
            let (a, b) = (NodeId::new(a.0, a.1), NodeId::new(b.0, b.1));
            prop_assert_eq!(NodeId::decode(&encoded(a)), Ok(a));
            prop_assert_eq!(a.cmp(&b), encoded(a).cmp(&encoded(b)));
        }
    }

    #[test]
    fn a_node_is_its_partition_and_its_number() {
        let node = NodeId::new(7, 42);
        assert_eq!((node.partition(), node.index()), (7, 42));
        assert_eq!(node.to_string(), "7:42");
        assert_eq!(encoded(node), [0, 0, 0, 7, 0, 0, 0, 42]);
    }

    #[test]
    fn a_reserved_bit_is_refused() {
        assert_eq!(
            NodeId::decode(&[0, 1, 0, 7, 0, 0, 0, 42]),
            Err(Malformed::Node)
        );
    }
}
