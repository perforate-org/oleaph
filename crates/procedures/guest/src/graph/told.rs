//! Nodes and values, as the host has them.

use lara_graph::{Value, ValueKind};
use oleaph_data::NodeId;

use crate::__bindings::oleaph::db::graph as host;
use crate::error::{Error, Refusal};

/// The integer the host knows `node` as: its key's bytes, from the highest.
pub(super) const fn bits(node: NodeId) -> u64 {
    let [p0, p1, p2, p3] = node.partition().to_be_bytes();
    let [n0, n1, n2, n3] = node.index().to_be_bytes();
    u64::from_be_bytes([p0, p1, p2, p3, n0, n1, n2, n3])
}

/// The node the host knows as `bits`.
pub(super) const fn node(bits: u64) -> NodeId {
    let [p0, p1, p2, p3, n0, n1, n2, n3] = bits.to_be_bytes();
    NodeId::new(
        u32::from_be_bytes([p0, p1, p2, p3]),
        u32::from_be_bytes([n0, n1, n2, n3]),
    )
}

/// How many bytes a `V` is kept in.
pub(super) fn width<V: Value>() -> usize {
    V::Bytes::default().as_ref().len()
}

/// What a `V` is.
pub(super) const fn kind<V: Value>() -> host::Kind {
    match V::KIND {
        ValueKind::RawBytes => host::Kind::RawBytes,
        ValueKind::Bool => host::Kind::Bool,
        ValueKind::Unsigned => host::Kind::Unsigned,
        ValueKind::Signed => host::Kind::Signed,
        ValueKind::Float => host::Kind::Float,
        ValueKind::Custom | _ => host::Kind::Custom,
    }
}

/// The `V` kept as `bytes`, as the host takes it.
pub(super) fn typed<V: Value>(bytes: &V::Bytes) -> host::Value {
    host::Value {
        kind: kind::<V>(),
        bytes: bytes.as_ref().to_vec(),
    }
}

/// The bytes that keep a `V`, when `value` is one: of its width and kind,
/// or `V` is raw bytes of its width.
pub(super) fn bytes<V: Value>(value: &host::Value) -> Result<V::Bytes, Error> {
    let mut bytes = V::Bytes::default();
    let into = bytes.as_mut();
    let of = kind::<V>();
    if into.len() != value.bytes.len() || of != host::Kind::RawBytes && of != value.kind {
        return Err(Refusal::Mistyped.into());
    }
    into.copy_from_slice(&value.bytes);
    Ok(bytes)
}

/// What an edge carries, as a `V`.
pub(super) fn edge_value<V: Value>(value: Option<&host::Value>) -> Result<V, Error> {
    let value = value.ok_or(Refusal::Mistyped)?;
    Ok(V::from_bytes(&bytes::<V>(value)?))
}

/// What a node has under a property, as a `V`.
pub(super) fn property_value<V: Value>(value: Option<&host::Value>) -> Result<Option<V>, Error> {
    let read = |kept| Ok(V::from_sortable_bytes(&bytes::<V>(kept)?));
    value.map(read).transpose()
}

#[cfg(test)]
mod tests {
    use lara_graph::Value as _;
    use oleaph_data::{KeyPart as _, NodeId};

    use super::{bits, edge_value, host, node, property_value, typed, width};
    use crate::error::{Error, Refusal};

    #[test]
    fn a_node_is_its_keys_integer() {
        let a = NodeId::new(0x000a_0102, 0x0304_0506);
        assert_eq!(bits(a), 0x000a_0102_0304_0506);
        assert_eq!(node(bits(a)), a);
        let mut key = Vec::new();
        a.put(&mut key);
        assert_eq!(key, bits(a).to_be_bytes());
    }

    #[test]
    fn a_value_reads_back_as_its_type_only() {
        let edge = typed::<i32>(&(-5_i32).to_bytes());
        assert_eq!(edge.bytes, (-5_i32).to_le_bytes());
        assert_eq!(width::<i32>(), edge.bytes.len());
        assert_eq!(edge_value(Some(&edge)), Ok(-5_i32));
        assert_eq!(edge_value(Some(&edge)), Ok((-5_i32).to_le_bytes()), "raw");
        let mistyped = Error::from(Refusal::Mistyped);
        assert_eq!(edge_value::<u32>(Some(&edge)), Err(mistyped), "its kind");
        assert_eq!(edge_value::<i64>(Some(&edge)), Err(mistyped), "its width");
        assert_eq!(edge_value::<i32>(None), Err(mistyped), "it carries none");

        let property = typed::<i32>(&(-5_i32).to_sortable_bytes());
        assert_eq!(property_value(Some(&property)), Ok(Some(-5_i32)));
        assert_eq!(property_value::<i32>(None), Ok(None));
        assert_eq!(property_value::<f32>(Some(&property)), Err(mistyped));
    }

    #[test]
    fn each_refusal_of_the_host_is_its_own() {
        let pairs = [
            (host::Refusal::ReadOnly, Refusal::ReadOnly),
            (host::Refusal::Missing, Refusal::Missing),
            (host::Refusal::Full, Refusal::Full),
            (host::Refusal::Mistyped, Refusal::Mistyped),
            (host::Refusal::Unkept, Refusal::Unkept),
            (host::Refusal::Reserved, Refusal::Reserved),
            (host::Refusal::Crowded, Refusal::Crowded),
            (host::Refusal::Declined, Refusal::Declined),
        ];
        for (host, own) in pairs {
            assert_eq!(Refusal::from(host), own);
        }
    }
}
