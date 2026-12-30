//! What names a node of a space's graph.

use std::fmt;

use crate::error::Malformed;
use crate::key::{KeyPart, KeyReader};

/// A node of a space's graph: the partition it lives in and its
/// number there. It never changes while the node lives.
///
/// It is a [`KeyPart`], so what a program keeps about its nodes is a map
/// of them: `Map<NodeId, Profile>`. As a key it takes 8 bytes: the partition
/// and the number, big-endian. A partition's number takes 21 bits
/// ([`Self::PARTITION_BITS`]), so a node's fits what a JavaScript number holds
/// whole, and a later format may give the bits above it meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId {
    partition: u32,
    index: u32,
}

impl NodeId {
    /// How many bits a partition's number takes.
    pub const PARTITION_BITS: u32 = 21;

    /// Node `index` of partition `partition`.
    #[must_use]
    pub const fn new(partition: u32, index: u32) -> Self {
        Self { partition, index }
    }

    /// The partition it lives in.
    #[must_use]
    pub const fn partition(self) -> u32 {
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
        self.partition.put(out);
        self.index.put(out);
    }

    fn read(reader: &mut KeyReader<'_>) -> Result<Self, Malformed> {
        let partition = u32::read(reader)?;
        if partition.checked_shr(Self::PARTITION_BITS) != Some(0) {
            return Err(Malformed::Node);
        }
        Ok(Self::new(partition, u32::read(reader)?))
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

    fn node() -> impl Strategy<Value = NodeId> {
        let partition = 0..1_u32 << NodeId::PARTITION_BITS;
        (partition, any::<u32>()).prop_map(|(partition, index)| NodeId::new(partition, index))
    }

    proptest! {
        #[test]
        fn a_node_reads_back_and_sorts_as_its_key(a in node(), b in node()) {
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
            NodeId::decode(&[0, 0x20, 0, 0, 0, 0, 0, 42]),
            Err(Malformed::Node)
        );
        let last = NodeId::new(0x1F_FFFF, 42);
        assert_eq!(NodeId::decode(&encoded(last)), Ok(last));
    }
}
