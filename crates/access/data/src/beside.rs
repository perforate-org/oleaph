//! What is kept about the nodes of a graph, each on the shard that holds
//! the node.

use std::borrow::Cow;
use std::fmt;
use std::marker::PhantomData;

use crate::error::Malformed;
use crate::key::{KeyPart as _, KeyReader, put_escaped};
use crate::map::Range;
use crate::node::NodeId;
use crate::record::Record;
use crate::value::Value;

/// The first byte of a key that lies in a slot
/// (`oleaph_storage::group::MARK`).
const MARK: u8 = 0xFF;

/// After the slot, a key that is the slot's own and no name's
/// (`oleaph_storage::group::reserved`).
const OWN: [u8; 2] = [0, 0];

/// After [`OWN`], the records of the slot's nodes.
const RECORDS: u8 = b'R';

/// After [`OWN`], what a named one keeps about the slot's nodes.
const NAMED: u8 = b'N';

/// After [`OWN`], the records of the edges that leave the slot's nodes.
const EDGES: u8 = b'E';

/// After [`OWN`], the mark of the slot's nodes for indexes.
const INDEXES: u8 = b'I';

/// After [`OWN`], what indexes have of the edges of the slot's nodes.
const INDEXED: u8 = b'X';

/// The key of what `partition` keeps for those who change its nodes, which
/// tells them which indexes there are to keep: beside the nodes, as their
/// records are.
///
/// ```text
/// 0xFF | partition u16 | 0x00 0x00 | 'I'
/// ```
#[must_use]
pub fn index_mark_key(partition: u16) -> Vec<u8> {
    let mut key = own(partition);
    key.push(INDEXES);
    key
}

/// The key of the record of an edge that leaves `from`, `number` telling it
/// from the others that do: beside the node, as the node's own record is.
///
/// ```text
/// 0xFF | partition u16 | 0x00 0x00 | 'E' | node u32 | number u64
/// ```
#[must_use]
pub fn edge_record_key(from: NodeId, number: u64) -> Vec<u8> {
    let mut key = own(from.partition());
    key.push(EDGES);
    from.index().put(&mut key);
    number.put(&mut key);
    key
}

/// What the keys of the entries begin with that `index` has of the edges of
/// `node`: beside the node, so that one shard holds them all.
///
/// ```text
/// 0xFF | partition u16 | 0x00 0x00 | 'X' | index u32 | node u32
/// ```
#[must_use]
pub fn edge_index_prefix(node: NodeId, index: u32) -> Vec<u8> {
    let mut key = edge_index_partition(node.partition(), index);
    node.index().put(&mut key);
    key
}

/// What those begin with that `index` has of the edges of every node of
/// `partition`.
#[must_use]
pub fn edge_index_partition(partition: u16, index: u32) -> Vec<u8> {
    let mut key = own(partition);
    key.push(INDEXED);
    index.put(&mut key);
    key
}

/// Room for the longest key here that has no name in it. Queries make keys by
/// the thousand, so each asks for its memory once.
const ROOM: usize = 24;

/// What the keys that are the own ones of the slot `partition` begin with.
fn own(partition: u16) -> Vec<u8> {
    let mut key = Vec::with_capacity(ROOM);
    key.push(MARK);
    partition.put(&mut key);
    key.extend_from_slice(&OWN);
    key
}

/// What is kept about each node of a graph, next to the node: a map of
/// nodes to `V` that a [`Map`](crate::Map) of [`NodeId`]s is not, for a
/// shard that holds a node holds what is kept beside it too.
///
/// A graph's partition and the slot of the same number are split from no
/// shard and move together, so each node's entry is a key of its
/// partition's slot:
///
/// ```text
/// 0xFF | partition u16 | 0x00 0x00 | 'R'                 | number u32
/// 0xFF | partition u16 | 0x00 0x00 | 'N' | name, escaped | number u32
/// ```
///
/// with both integers big-endian: a partition's entries lie in the order
/// of its nodes' numbers, as the graph lists the nodes. Those of the whole
/// graph lie apart, a run in each partition ([`Self::of_partition`]).
///
/// Removing a node does not remove what is kept beside it.
///
/// ```
/// use oleaph_data::{Beside, NodeId};
///
/// let notes: Beside<String> = Beside::named("notes");
/// let node = NodeId::new(7, 42);
/// let key = notes.key(node);
/// assert_eq!(key, *b"\xFF\x00\x07\x00\x00Nnotes\x00\x01\x00\x00\x00\x2A");
/// assert_eq!(notes.read_key(&key), Ok(node));
/// ```
pub struct Beside<V> {
    /// What the key goes on with between [`OWN`] and the number.
    kept: Cow<'static, [u8]>,
    types: PhantomData<fn() -> V>,
}

impl<V> fmt::Debug for Beside<V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Beside").field("kept", &self.kept).finish()
    }
}

impl<V> Clone for Beside<V> {
    fn clone(&self) -> Self {
        Self {
            kept: self.kept.clone(),
            types: PhantomData,
        }
    }
}

impl Beside<Record> {
    /// The records of the nodes: what each has under the properties that
    /// the graph itself does not keep. A query reads and writes these.
    #[must_use]
    pub fn records() -> Self {
        Self {
            kept: Cow::Borrowed(&[RECORDS]),
            types: PhantomData,
        }
    }
}

impl<V: Value> Beside<V> {
    /// What is kept under `name`: no two names share a key, and none
    /// shares one with the records.
    #[must_use]
    pub fn named(name: &str) -> Self {
        let mut kept = vec![NAMED];
        put_escaped(name.as_bytes(), &mut kept);
        Self {
            kept: Cow::Owned(kept),
            types: PhantomData,
        }
    }

    /// The bytes what is kept about `node` lies under.
    #[must_use]
    pub fn key(&self, node: NodeId) -> Vec<u8> {
        let mut key = self.prefix(node.partition());
        node.index().put(&mut key);
        key
    }

    /// The node whose entry lies under `bytes`.
    ///
    /// # Errors
    ///
    /// [`Malformed::Outside`] when they are no key of this one, and
    /// [`Malformed::Truncated`] or [`Malformed::Trailing`] when no node's
    /// number, or more than one, follows.
    pub fn read_key(&self, bytes: &[u8]) -> Result<NodeId, Malformed> {
        let slot = bytes.strip_prefix(&[MARK]).ok_or(Malformed::Outside)?;
        let partition = u16::read(&mut KeyReader::new(slot))?;
        let number = bytes
            .strip_prefix(self.prefix(partition).as_slice())
            .ok_or(Malformed::Outside)?;
        let mut reader = KeyReader::new(number);
        let node = NodeId::new(partition, u32::read(&mut reader)?);
        if reader.is_done() {
            Ok(node)
        } else {
            Err(Malformed::Trailing)
        }
    }

    /// The keys of the nodes of `partition`, in the order of their
    /// numbers.
    #[must_use]
    pub fn of_partition(&self, partition: u16) -> Range {
        Range::under(self.prefix(partition))
    }

    /// What the keys of the nodes of `partition` begin with.
    fn prefix(&self, partition: u16) -> Vec<u8> {
        let mut key = own(partition);
        key.extend_from_slice(&self.kept);
        key
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{Beside, edge_index_partition, edge_index_prefix, edge_record_key, index_mark_key};
    use crate::error::Malformed;
    use crate::node::NodeId;
    use crate::record::Record;

    fn node() -> impl Strategy<Value = NodeId> {
        (any::<u16>(), any::<u32>()).prop_map(|(partition, index)| NodeId::new(partition, index))
    }

    proptest! {
        #[test]
        fn a_partitions_range_holds_its_nodes_in_order_and_no_others(
            a in node(), b in node(), name in "[a-zNR\\x00]{0,6}", other in "[a-zNR\\x00]{0,6}",
        ) {
            let notes: Beside<String> = Beside::named(&name);
            let of_a = notes.of_partition(a.partition());
            prop_assert_eq!(notes.read_key(&notes.key(a)), Ok(a));
            prop_assert!(of_a.contains(&notes.key(a)));
            prop_assert_eq!(of_a.contains(&notes.key(b)), a.partition() == b.partition());
            prop_assert_eq!(notes.key(a).cmp(&notes.key(b)), a.cmp(&b));
            prop_assert!(!of_a.contains(&Beside::records().key(a)), "a record");
            if other != name {
                let others: Beside<String> = Beside::named(&other);
                prop_assert!(!of_a.contains(&others.key(a)), "another name's");
                prop_assert_eq!(notes.read_key(&others.key(a)).ok(), None);
            }
        }
    }

    #[test]
    fn a_record_lies_under_ten_bytes() {
        let records = Beside::<Record>::records();
        let key = records.key(NodeId::new(0x0102, 3));
        assert_eq!(key, *b"\xFF\x01\x02\x00\x00R\x00\x00\x00\x03");
        assert_eq!(records.read_key(&key), Ok(NodeId::new(0x0102, 3)));
        let last = records.key(NodeId::new(0x0102, u32::MAX));
        assert!(records.of_partition(0x0102).contains(&last), "the last");
        let same = records.clone();
        drop(records);
        assert_eq!(same.key(NodeId::new(0x0102, 3)), key, "a copy");
        assert!(format!("{same:?}").starts_with("Beside {"), "debug");
    }

    #[test]
    fn the_record_of_an_edge_lies_beside_the_node_it_leaves() {
        let node = NodeId::new(0x0102, 3);
        let key = edge_record_key(node, 0x0405);
        assert_eq!(
            key,
            *b"\xFF\x01\x02\x00\x00E\x00\x00\x00\x03\x00\x00\x00\x00\x00\x00\x04\x05"
        );
        let records = Beside::<Record>::records();
        assert_eq!(records.read_key(&key), Err(Malformed::Outside), "no node's");
    }

    #[test]
    fn what_an_index_has_of_the_edges_of_a_node_lies_beside_it() {
        let node = NodeId::new(0x0102, 3);
        let of_node = edge_index_prefix(node, 0x0405);
        assert_eq!(
            of_node,
            *b"\xFF\x01\x02\x00\x00X\x00\x00\x04\x05\x00\x00\x00\x03"
        );
        assert!(of_node.starts_with(&edge_index_partition(0x0102, 0x0405)));
        assert!(!of_node.starts_with(&edge_index_partition(0x0102, 0x0406)));
    }

    #[test]
    fn what_a_partition_says_of_its_indexes_lies_in_it() {
        let key = index_mark_key(0x0102);
        assert_eq!(key, *b"\xFF\x01\x02\x00\x00I");
    }

    #[test]
    fn other_bytes_are_no_nodes_entry() {
        let records = Beside::<Record>::records();
        let read = |bytes: &[u8]| records.read_key(bytes);
        assert_eq!(read(b""), Err(Malformed::Outside), "nothing");
        assert_eq!(read(b"plain"), Err(Malformed::Outside), "no slot");
        assert_eq!(read(b"\xFF\x01"), Err(Malformed::Truncated), "half a slot");
        assert_eq!(
            read(b"\xFF\x01\x02\x00\x00N"),
            Err(Malformed::Outside),
            "something else beside"
        );
        assert_eq!(
            read(b"\xFF\x01\x02\x00\x00R\x00"),
            Err(Malformed::Truncated),
            "half a number"
        );
        assert_eq!(
            read(b"\xFF\x01\x02\x00\x00R\x00\x00\x00\x03\x00"),
            Err(Malformed::Trailing),
            "more than a number"
        );
    }
}
