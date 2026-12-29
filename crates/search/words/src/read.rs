//! The texts of a shard's nodes, as the state of a replica has them.

use std::collections::BTreeMap;

use lara_graph::NodeId;
use leaph_gql::Value;
use leaph_gql::ast::CmpOp;
use oleaph_data::{Beside, PropertyId, Record, Worded, WordedAs};
use oleaph_gql::Criterion;
use oleaph_graph::{GlobalVertexId, Vgp};
use oleaph_index::{Document, Filter};
use oleaph_raft::Followed;
use oleaph_shard::{Shard, ShardStateOn};
use oleaph_storage::{AnyMedium, Keys, Version};

/// The field of a document that has the numbers of its vertex's labels.
const LABELS: &str = "labels";

/// What became of some documents of each of some indexes: what each now is,
/// or that it is none.
pub(crate) type Documents = BTreeMap<u32, BTreeMap<Vec<u8>, Option<Document>>>;

/// The state's medium could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unread;

/// What a round takes.
#[derive(Debug)]
pub(crate) enum Round {
    /// These documents changed until this version, when this was the shard.
    Changed(Version, Shard, Documents),
    /// Any may have, until this version.
    Any(Version),
}

/// What a round takes from `state`, of which `followed` changed.
pub(crate) fn round(state: &ShardStateOn<AnyMedium>, followed: Followed) -> Result<Round, Unread> {
    let at = state.kv().version();
    match followed {
        Followed::Keys(keys) => {
            let documents = documents(state, &keys)?;
            Ok(Round::Changed(at, state.shard().clone(), documents))
        }
        Followed::Everything | _ => Ok(Round::Any(at)),
    }
}

/// The documents that the entries at `keys` tell of.
pub(crate) fn documents(
    state: &ShardStateOn<AnyMedium>,
    keys: &[Vec<u8>],
) -> Result<Documents, Unread> {
    let mut documents = Documents::new();
    for key in keys {
        let Some(Worded { index, node }) = Worded::told_by(key) else {
            continue;
        };
        let is_here = state.shard().keys().contains(key);
        let document = if is_here { document(state, key)? } else { None };
        let of_index = documents.entry(index).or_default();
        let vertex = GlobalVertexId::new(Vgp::new(node.partition()), NodeId::new(node.index()));
        drop(of_index.insert(document_of(vertex), document));
    }
    Ok(documents)
}

/// The text of which the entry at `key` tells, if it is there, and what that
/// says besides.
fn document(state: &ShardStateOn<AnyMedium>, key: &[u8]) -> Result<Option<Document>, Unread> {
    let get = |at: &[u8]| read(state, at);
    let entry = Worded::told_by(key).zip(get(key)?);
    let told = entry.and_then(|(worded, value)| Some((worded, WordedAs::from_bytes(&value)?)));
    let Some((worded, told)) = told else {
        return Ok(None);
    };
    let record = get(&Beside::records().key(worded.node))?;
    let record = record.and_then(|bytes| <Record as oleaph_data::Value>::from_bytes(bytes).ok());
    let kept = record.as_ref().and_then(|record| record.get(told.property));
    Ok(match kept.map(Value::from_binary_bytes) {
        Some(Ok(Value::Text(text))) => Some(Document::told(text, facts(&told))),
        Some(_) | None => None,
    })
}

/// What `told` says of a text, each under the name of its field.
fn facts(told: &WordedAs) -> Vec<(String, Value)> {
    let labels = told.labels.iter();
    let labels = labels.map(|label| (LABELS.to_owned(), Value::Uint16(*label)));
    let beside = told.beside.iter().filter_map(|(property, kept)| {
        let value = Value::from_binary_bytes(kept).ok()?;
        Some((field(*property), value))
    });
    labels.chain(beside).collect()
}

/// The field of what is kept under `property`.
fn field(property: PropertyId) -> String {
    property.get().to_string()
}

/// Which documents `criterion` is so of; `None` when it asks for what they do
/// not say.
pub(crate) fn filter(criterion: &Criterion) -> Option<Filter> {
    let each = |some: &[Criterion]| some.iter().map(filter).collect::<Option<Vec<_>>>();
    // The vertex of every text has a label.
    let always = || Filter::exists(LABELS);
    let never = || !always();
    Some(match criterion {
        Criterion::Label(label) => {
            Filter::compare(LABELS, CmpOp::Eq, &Value::Uint16(label.id())).ok()?
        }
        Criterion::Fact(fact) => {
            let (field, op) = (field(fact.property()), fact.comparison().op());
            let any = fact
                .values()
                .map(|value| Filter::compare(&field, op, &value).ok());
            let any = any.collect::<Option<Vec<_>>>()?;
            any.into_iter().reduce(Filter::or).unwrap_or_else(never)
        }
        Criterion::All(all) => {
            let all = each(all)?.into_iter().reduce(Filter::and);
            all.unwrap_or_else(always)
        }
        Criterion::Any(any) => {
            let any = each(any)?.into_iter().reduce(Filter::or);
            any.unwrap_or_else(never)
        }
    })
}

fn read(state: &ShardStateOn<AnyMedium>, key: &[u8]) -> Result<Option<Vec<u8>>, Unread> {
    type Failed = <AnyMedium as Keys>::Error;
    let value = state.kv().get(key).map_err(|_: Failed| Unread)?;
    Ok(value.map(std::borrow::Cow::into_owned))
}

/// What the document of `vertex` is called in an index.
pub(crate) fn document_of(vertex: GlobalVertexId) -> Vec<u8> {
    vertex.to_bits().to_be_bytes().to_vec()
}

/// The vertex whose document is called `name`.
pub(crate) fn vertex_of(name: &[u8]) -> Option<GlobalVertexId> {
    GlobalVertexId::from_bits(u64::from_be_bytes(name.try_into().ok()?))
}
