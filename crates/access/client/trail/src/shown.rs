//! What a space changed, as JSON that says what programs and queries call it.
//!
//! Each change is an object that says what is so from then on, all of it, so
//! that doing one twice does no harm but to an edge without an `id`:
//!
//! ```text
//! {"op": "put",    "node": {"id": 1, "labels": ["Person"], "properties": {"name": "Ann"}}}
//! {"op": "delete", "node": {"id": 1}}
//! {"op": "put",    "edge": {"id": "1-7", "from": 1, "to": 2, "label": "KNOWS", "properties": {}}}
//! {"op": "delete", "edge": {"id": "1-7", "from": 1, "to": 2, "label": "KNOWS"}}
//! {"op": "put",    "key": "k", "value": "v", "expires": "2027-01-01T00:00:00.000000000Z"}
//! {"op": "put",    "redis": {"key": "k", "type": "hash", "field": "f"}, "value": "v"}
//! {"op": "delete", "key": "k"}
//! ```
//!
//! An edge without properties, or whose label says how they lie with it, has no
//! `id`: any of those alike is meant. One whose properties alone changed is told
//! by its `id`, without its ends.

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use oleaph_data::Record;
use oleaph_feed::Act;
use oleaph_gql::{Bond, Catalog, Name, Numbered, Properties, Spelled, Value, json};
use oleaph_graph::{Deed, EdgeValue, Ends, GlobalVertexId, Row};
use oleaph_resp::Piece;
use oleaph_storage::{Deadline, Lifetime, Score, group};
use serde_json::{Map, Value as Json};

use super::{Known, Moment};

/// Shows what a space changes, by the names it gives what is in its graph.
#[derive(Debug)]
pub struct Shown {
    catalog: Catalog,
    /// How a moment is written.
    written: fn(Deadline) -> String,
}

/// What the changes of one moment come to.
#[derive(Default)]
struct Sum<'a> {
    nodes: BTreeMap<GlobalVertexId, &'a Row>,
    gone: BTreeSet<GlobalVertexId>,
    /// What is kept beside a vertex, and beside an edge that leaves one.
    records: BTreeMap<GlobalVertexId, &'a [u8]>,
    beside: BTreeMap<(GlobalVertexId, u64), &'a [u8]>,
    edges: Vec<(Op, Ends, Option<EdgeValue>)>,
    keys: Vec<Json>,
}

impl<'a> Sum<'a> {
    fn note(&mut self, deed: &'a Deed) {
        match deed {
            Deed::Changed(row) => {
                let _older = self.nodes.insert(row.vertex, row);
                let _was = self.gone.remove(&row.vertex);
            }
            Deed::Gone(vertex) => {
                let _was = self.nodes.remove(vertex);
                let _new = self.gone.insert(*vertex);
            }
            Deed::Linked(ends, value) => self.edges.push((Op::Put, *ends, *value)),
            Deed::Unlinked(ends, value) => self.edges.push((Op::Delete, *ends, *value)),
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Put,
    Delete,
}

impl Op {
    /// The change that does this to `what`, which is called `kind`.
    fn to(self, kind: &'static str, what: impl Into<Json>) -> Json {
        let op = match self {
            Self::Put => "put",
            Self::Delete => "delete",
        };
        let fields = [("op", Json::from(op)), (kind, what.into())];
        object(fields)
    }
}

impl Shown {
    /// By the names that it is yet to be told, each moment being `written` so.
    #[must_use]
    pub fn new(written: fn(Deadline) -> String) -> Self {
        Self::by(Catalog::default(), written)
    }

    /// By the names that `catalog` gives, until the space changes them, each
    /// moment being `written` so.
    #[must_use]
    pub const fn by(catalog: Catalog, written: fn(Deadline) -> String) -> Self {
        Self { catalog, written }
    }

    /// The line that tells of `moment` those who know `known` once they read it:
    /// `None` when nothing changed then but what the space keeps for itself.
    ///
    /// ```text
    /// {"at": "2026-12-31T00:00:00.000000000Z", "changes": […]}
    /// {"at": "2026-12-31T00:00:00.000000000Z", "copying": true, "changes": […]}
    /// ```
    pub fn line(&mut self, moment: &Moment, known: Known) -> Option<Json> {
        let changes = self.all(&moment.acts);
        (!changes.is_empty()).then(|| self.told(moment.at, known, changes))
    }

    /// The line that says that nothing else changed by `moment`.
    #[must_use]
    pub fn still(&self, moment: Deadline) -> Json {
        self.told(moment, Known::All, Vec::new())
    }

    fn told(&self, at: Deadline, known: Known, changes: Vec<Json>) -> Json {
        let copying = match known {
            Known::Some => Some(("copying", true.into())),
            Known::All => None,
        };
        let at = Some(("at", Json::from((self.written)(at))));
        let changes = Some(("changes", changes.into()));
        object([at, copying, changes].into_iter().flatten())
    }

    /// `acts`, all that the space changed at one moment, in an order to do it
    /// in: nothing when that was nothing but what it keeps for itself.
    fn all(&mut self, acts: &[Act]) -> Vec<Json> {
        self.learn(acts);
        let sum = self.sum(acts);
        let by = Spelled::by(&self.catalog);
        let nodes = sum.nodes.iter().map(|(vertex, row)| {
            let record = sum.records.get(vertex).copied().unwrap_or_default();
            node(by, row, record)
        });
        let mut told = BTreeSet::new();
        let edges = sum.edges.iter().map(|(op, ends, value)| {
            let bond = Bond::of(*ends, *value);
            let number = kept_by(&bond).map(|number| (ends.from(), number));
            let record = number.and_then(|number| sum.beside.get(&number).copied());
            told.extend(number);
            Self::edge(by, &self.catalog, (*op, &bond), record)
        });
        let edges: Vec<_> = edges.collect();
        let revised = sum.beside.iter().filter(|(edge, _)| !told.contains(edge));
        let revised = revised.map(|((from, number), bytes)| {
            let fields = [
                ("id", edge_id(*from, *number)),
                ("properties", properties(by.record(&record(bytes)))),
            ];
            Op::Put.to("edge", object(fields))
        });
        let gone = sum.gone.iter().map(|vertex| {
            let id = [("id", Json::from(vertex.to_bits()))];
            Op::Delete.to("node", object(id))
        });
        let graph = nodes.chain(edges).chain(revised).chain(gone);
        graph.chain(sum.keys).collect()
    }

    /// Goes by the names that the space has from this moment on.
    fn learn(&mut self, acts: &[Act]) {
        let catalog = group::catalog();
        let mut learnt = acts.iter().filter_map(|act| match act {
            Act::Put { key, value, .. } if *key == catalog => Catalog::decode(value).ok(),
            Act::Put { .. } | Act::Removed(_) | Act::Graph(_) | _ => None,
        });
        if let Some(newest) = learnt.next_back() {
            self.catalog = newest;
        }
    }

    fn sum<'a>(&self, acts: &'a [Act]) -> Sum<'a> {
        let mut sum = Sum::default();
        for act in acts {
            match act {
                Act::Put {
                    key,
                    value,
                    lifetime,
                } => self.put(&mut sum, key, value, *lifetime),
                Act::Removed(key) => self.remove(&mut sum, key),
                Act::Graph(deed) => sum.note(deed),
                _ => {}
            }
        }
        sum
    }

    fn remove(&self, sum: &mut Sum<'_>, key: &[u8]) {
        if let Some(edge) = group::recorded_edge(key) {
            let _was = sum.beside.remove(&edge);
        } else if let Some(vertex) = group::recorded(key) {
            let _was = sum.records.remove(&vertex);
        } else if !group::is_own(key) {
            sum.keys.extend(self.key(Op::Delete, key, None));
        }
    }

    fn put<'a>(&self, sum: &mut Sum<'a>, key: &[u8], value: &'a [u8], lifetime: Lifetime) {
        if let Some(edge) = group::recorded_edge(key) {
            let _was = sum.beside.insert(edge, value);
        } else if let Some(vertex) = group::recorded(key) {
            let _was = sum.records.insert(vertex, value);
        } else if !group::is_own(key) {
            sum.keys
                .extend(self.key(Op::Put, key, Some((value, lifetime))));
        }
    }

    /// The change that does `op` to `key`, which holds that from then on; `None`
    /// when others tell it.
    fn key(&self, op: Op, key: &[u8], held: Option<(&[u8], Lifetime)>) -> Option<Json> {
        let redis = Piece::of(key);
        let held_value = held.map(|(value, _)| value);
        let (mut told, value) = match &redis {
            None => (op.to("key", text(key)), held_value.map(text)),
            Some((name, piece)) => {
                let (piece, value) = piece_of(name, piece, held_value)?;
                (op.to("redis", piece), value)
            }
        };
        let fields = told.as_object_mut()?;
        if let Some(value) = value {
            let _none = fields.insert("value".to_owned(), value);
        }
        if let Some(at) = held.and_then(|(_, lifetime)| lifetime.deadline()) {
            let _none = fields.insert("expires".to_owned(), (self.written)(at).into());
        }
        Some(told)
    }

    /// The change that does `op` to the edge `bond`, beside which `record` is.
    fn edge(
        by: Spelled<'_>,
        catalog: &Catalog,
        (op, bond): (Op, &Bond),
        record_of: Option<&[u8]>,
    ) -> Json {
        let ends = bond.ends();
        let id = kept_by(bond).map(|number| ("id", edge_id(ends.from(), number)));
        let known = [
            ("from", Json::from(ends.from().to_bits())),
            ("to", ends.to().to_bits().into()),
            ("label", by.edge_label(ends.label()).as_str().into()),
        ];
        let had = match bond {
            Bond::Bare(_) => None,
            // One that goes is known by its number.
            Bond::Numbered(_) if op == Op::Delete => None,
            Bond::Numbered(_) => Some(by.record(&record(record_of.unwrap_or_default()))),
            Bond::Packed(_, value) => {
                let carried = catalog.carried(ends.label(), value);
                carried.map(|carried| by.record(&carried))
            }
            Bond::Valued(_, value) => {
                let own = json::written(&Value::Bytes(value.bytes().to_vec()));
                return op.to("edge", object(known.into_iter().chain([("value", own)])));
            }
        };
        let had = had.map(|had| ("properties", properties(had)));
        op.to("edge", object(id.into_iter().chain(known).chain(had)))
    }
}

/// The number by which the properties of `bond` are kept, if they are by one.
const fn kept_by(bond: &Bond) -> Option<u64> {
    match bond {
        Bond::Numbered(Numbered { number, .. }) => Some(*number),
        Bond::Bare(_) | Bond::Packed(..) | Bond::Valued(..) => None,
    }
}

fn edge_id(from: GlobalVertexId, number: u64) -> Json {
    format!("{}-{number}", from.to_bits()).into()
}

/// The change that has a vertex be as `row`, beside which `kept` is.
fn node(by: Spelled<'_>, row: &Row, kept: &[u8]) -> Json {
    let labels = row.labels.iter().map(|label| by.node_label(*label));
    let labels: Vec<Json> = labels.map(|label| label.as_str().into()).collect();
    let fields = [
        ("id", Json::from(row.vertex.to_bits())),
        ("labels", labels.into()),
        ("properties", properties(by.vertex(row, record(kept)))),
    ];
    Op::Put.to("node", object(fields))
}

/// The record that `bytes` are: an empty one when they are none.
fn record(bytes: &[u8]) -> Record {
    Record::read(bytes.to_vec()).unwrap_or_default()
}

fn properties(of: Properties) -> Json {
    let one = |(name, value): (Name, Value)| (name.as_str().to_owned(), json::written(&value));
    Json::Object(of.into_iter().map(one).collect())
}

/// `bytes` as a text, or in base64 when they are none.
fn text(bytes: &[u8]) -> Json {
    str::from_utf8(bytes).map_or_else(
        |_| object([("base64", Json::from(STANDARD.encode(bytes)))]),
        Json::from,
    )
}

fn object(fields: impl IntoIterator<Item = (&'static str, Json)>) -> Json {
    let fields = fields.into_iter();
    Json::Object(
        fields
            .map(|(name, value)| (name.to_owned(), value))
            .collect::<Map<_, _>>(),
    )
}

/// Which `piece` of the Redis key `name` it is, and what it `held`; `None` for
/// one that follows from the others.
fn piece_of(name: &[u8], piece: &Piece, held: Option<&[u8]>) -> Option<(Json, Option<Json>)> {
    let value = held.map(text);
    let (kind, part, value) = match piece {
        Piece::String => ("string", None, value),
        Piece::Field(field) => ("hash", Some(("field", text(field))), value),
        Piece::Member(member) => ("set", Some(("member", text(member))), None),
        Piece::Scored(member) => {
            let score = held.and_then(Score::decode);
            let score = score.map(|score| json::written(&Value::Float64(score.get())));
            ("zset", Some(("member", text(member))), score)
        }
        // So that places sort as their texts do.
        Piece::Place(at) => ("list", Some(("place", format!("{at:020}").into())), value),
        Piece::Implied | _ => return None,
    };
    let known = [("key", text(name)), ("type", kind.into())];
    Some((object(known.into_iter().chain(part)), value))
}

#[cfg(test)]
mod tests;
