//! A statement as a program in another language asks for it.
//!
//! ```text
//! frame  = 0 text record                  a query in GQL and its parameters
//!        | 1 names ids record             add a node: labels, near, properties
//!        | 2 id                           remove a node
//!        | 3 id id text record            add an edge: from, to, label, properties
//!        | 4 id id text                   remove edges: from, to, label
//!        | 5 id record                    set properties
//!        | 6 id names | 7 id names        add labels, remove labels
//!        | 8 ids                          nodes
//!        | 9 ids hop | 10 ids hop | 11 ids hop  neighbors, edges, degrees
//!        | 12 id id text                  whether there is an edge
//!        | 13 ids count u32 hop*          follow
//!        | 14 text list                  a query in SQL and its parameters
//!        | 15 id id hop                  one of the shortest paths
//!        | 16 id id                      make one node of two: the one kept, the other
//! text   = len u32 UTF-8
//! names  = count u32 text*
//! ids    = count u32 id*
//! id     = u64
//! hop    = 0 out | 1 in | 2 either, then names
//! record = a record as `Value::to_binary_bytes` has it, to the end
//! list   = a list as that has it, to the end
//! ```
//!
//! `crates/access/data/js/src/query/ask.ts` and
//! `crates/access/python/oleaph/_ask.py` lay them out.

use std::collections::BTreeMap;

use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader};
use oleaph_graph::GlobalVertexId;

use super::{Hop, Statement, Way};
use crate::catalog::name::{BadName, Name};
use crate::catalog::permit::sub_graph::SubGraph;
use crate::parsed::text::{Text, numbered};

/// Why a frame says no statement.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Misread {
    /// It is none.
    #[error(transparent)]
    Frame(#[from] DecodeError),
    /// What is to be the name of a label or a property is none.
    #[error(transparent)]
    Name(#[from] BadName),
}

const GQL: u8 = 0;
const ADD_NODE: u8 = 1;
const REMOVE_NODE: u8 = 2;
const ADD_EDGE: u8 = 3;
const REMOVE_EDGES: u8 = 4;
const SET: u8 = 5;
const ADD_LABELS: u8 = 6;
const REMOVE_LABELS: u8 = 7;
const NODES: u8 = 8;
const NEIGHBORS: u8 = 9;
const EDGES: u8 = 10;
const DEGREES: u8 = 11;
const LINKED: u8 = 12;
const FOLLOW: u8 = 13;
const SQL: u8 = 14;
const SHORTEST: u8 = 15;
const MERGE_NODES: u8 = 16;
const ADD_EDGE_ACYCLIC: u8 = 17;
const WITHIN: u8 = 18;

/// The statement that `frame` asks for.
pub(super) fn decode(frame: &[u8]) -> Result<Statement, Misread> {
    let mut reader = Reader::new(frame);
    let mut tag = reader.read::<u8>()?;
    let mut within: Option<SubGraph> = None;
    while tag == WITHIN {
        let inner = SubGraph::decode(&mut reader)?;
        within = Some(within.unwrap_or_default().among(&inner));
        tag = reader.read()?;
    }
    let statement = asked(tag, &mut reader)?;
    reader.finish()?;
    Ok(match within {
        None => statement,
        Some(within) => statement.within(within),
    })
}

/// The statement of `tag` whose rest is all of `reader`.
fn asked(tag: u8, reader: &mut Reader<'_>) -> Result<Statement, Misread> {
    Ok(match tag {
        GQL => Statement::new(Text::gql(text(reader)?), record(reader)?),
        SQL => Statement::new(Text::sql(text(reader)?), list(reader)?),
        ADD_NODE => {
            let labels = many(reader, name)?;
            let near = many(reader, id)?;
            Statement::add_node(&labels, &properties(reader)?, &near)
        }
        REMOVE_NODE => Statement::remove_node(id(reader)?),
        ADD_EDGE => {
            let ends = pair(reader)?;
            let label = name(reader)?;
            Statement::add_edge(ends, &label, &properties(reader)?)
        }
        ADD_EDGE_ACYCLIC => {
            let ends = pair(reader)?;
            let label = name(reader)?;
            Statement::add_edge_acyclic(ends, &label, &properties(reader)?)
        }
        REMOVE_EDGES => Statement::remove_edges(pair(reader)?, &name(reader)?),
        SET => Statement::set(id(reader)?, &properties(reader)?),
        ADD_LABELS => Statement::add_labels(id(reader)?, &many(reader, name)?),
        REMOVE_LABELS => Statement::remove_labels(id(reader)?, &many(reader, name)?),
        NODES => Statement::nodes(&many(reader, id)?),
        NEIGHBORS => Statement::neighbors(&many(reader, id)?, &hop(reader)?),
        EDGES => Statement::edges(&many(reader, id)?, &hop(reader)?),
        DEGREES => Statement::degrees(&many(reader, id)?, &hop(reader)?),
        LINKED => Statement::linked(pair(reader)?, &name(reader)?),
        FOLLOW => Statement::follow(&many(reader, id)?, &many(reader, hop)?),
        SHORTEST => Statement::shortest(pair(reader)?, &hop(reader)?),
        MERGE_NODES => Statement::merge_nodes(pair(reader)?),
        other => return Err(DecodeError::Tag(other).into()),
    })
}

fn text<'frame>(reader: &mut Reader<'frame>) -> Result<&'frame str, DecodeError> {
    str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)
}

fn name(reader: &mut Reader<'_>) -> Result<Name, Misread> {
    Ok(Name::new(text(reader)?)?)
}

fn id(reader: &mut Reader<'_>) -> Result<GlobalVertexId, Misread> {
    Ok(GlobalVertexId::decode(reader)?)
}

fn pair(reader: &mut Reader<'_>) -> Result<[GlobalVertexId; 2], Misread> {
    Ok([id(reader)?, id(reader)?])
}

/// As many as `reader` says, each as `one` reads it.
fn many<T>(
    reader: &mut Reader<'_>,
    mut one: impl FnMut(&mut Reader<'_>) -> Result<T, Misread>,
) -> Result<Vec<T>, Misread> {
    (0..reader.read::<u32>()?).map(|_| one(reader)).collect()
}

fn hop(reader: &mut Reader<'_>) -> Result<Hop, Misread> {
    let way = match reader.read::<u8>()? {
        0 => Way::Out,
        1 => Way::In,
        2 => Way::Either,
        other => return Err(DecodeError::Tag(other).into()),
    };
    let labels = many(reader, name)?;
    Ok(Hop { labels, way })
}

/// The fields of the record that is the rest of `reader`.
fn record(reader: &mut Reader<'_>) -> Result<BTreeMap<String, Value>, DecodeError> {
    match Value::from_binary_bytes(reader.rest()) {
        Ok(Value::Record(fields)) => Ok(fields.into_iter().collect()),
        _ => Err(DecodeError::Invalid),
    }
}

/// The parameters in the list that is the rest of `reader`.
fn list(reader: &mut Reader<'_>) -> Result<BTreeMap<String, Value>, DecodeError> {
    match Value::from_binary_bytes(reader.rest()) {
        Ok(Value::List(values)) => Ok(numbered(values)),
        _ => Err(DecodeError::Invalid),
    }
}

fn properties(reader: &mut Reader<'_>) -> Result<BTreeMap<Name, Value>, Misread> {
    let fields = record(reader)?.into_iter();
    let fields = fields.map(|(name, value)| Ok((Name::new(&name)?, value)));
    fields.collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::slice;

    use leaph_gql::Value;
    use oleaph_codec::{DecodeError, put_bytes};
    use oleaph_graph::GlobalVertexId;
    use proptest::collection::vec;
    use proptest::prelude::{any, proptest};

    use super::{BadName, Hop, Misread, Name, Statement, SubGraph, Text, Way};
    use crate::{Comparison, Test};

    fn text(text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        put_bytes(&mut out, text.as_bytes()).unwrap();
        out
    }

    fn node(bits: u64) -> GlobalVertexId {
        GlobalVertexId::from_bits(bits).unwrap()
    }

    fn one() -> Vec<u8> {
        1_u32.to_le_bytes().to_vec()
    }

    fn id(bits: u64) -> Vec<u8> {
        bits.to_le_bytes().to_vec()
    }

    fn ids(bits: u64) -> Vec<u8> {
        [one(), id(bits)].concat()
    }

    fn names(name: &str) -> Vec<u8> {
        [one(), text(name)].concat()
    }

    fn name(name: &str) -> Name {
        Name::new(name).unwrap()
    }

    /// The frame of `tag` and `rest` asks for `statement`, and with more of
    /// it for none.
    fn asks_for((tag, rest, statement): (u8, Vec<Vec<u8>>, Statement)) {
        let mut frame = vec![tag];
        frame.extend(rest.concat());
        assert_eq!(Statement::decode(&frame), Ok(statement), "{tag}");
        frame.push(0);
        assert!(Statement::decode(&frame).is_err(), "{tag} and more");
    }

    #[test]
    fn a_frame_asks_within_all_the_parts_it_names() {
        let adults = Value::Int64(18);
        let adults = Test::new(name("age"), Comparison::AtLeast, &adults).unwrap();
        let of = |label: &str, tests| SubGraph::default().of_nodes([(name(label), tests)]);
        let known = of("Person", Vec::new()).of_edges([(name("KNOWS"), Vec::new())]);
        let grown = of("Person", vec![adults]);
        let nodes = || Statement::nodes(&[node(7)]);
        let mut frame = Vec::new();
        for part in [&known, &grown] {
            frame.push(super::WITHIN);
            part.encode(&mut frame).unwrap();
        }
        let before = frame.len();
        frame.extend([vec![super::NODES], ids(7)].concat());
        let both = nodes().within(known.among(&grown));
        assert_eq!(Statement::decode(&frame), Ok(both.clone()));
        assert_ne!(both, nodes().within(grown));
        for end in 0..frame.len() {
            assert!(Statement::decode(&frame[..end]).is_err(), "{end}");
        }
        assert!(Statement::decode(&frame[..before]).is_err(), "asks nothing");
    }

    #[test]
    fn a_frame_asks_for_the_change_of_its_tag() {
        let ages = Value::Record(vec![("age".to_owned(), Value::Int64(1))]);
        let ages = || ages.to_binary_bytes().unwrap();
        let age = BTreeMap::from([(name("age"), Value::Int64(1))]);
        let given = BTreeMap::from([("age".to_owned(), Value::Int64(1))]);
        let [knows, likes] = ["KNOWS", "LIKES"].map(name);
        let one_seven = Value::List(vec![Value::Int64(7)]);
        let one_seven = one_seven.to_binary_bytes().unwrap();
        let all = [
            (
                0,
                vec![text("RETURN $age"), ages()],
                Statement::new(Text::gql("RETURN $age"), given),
            ),
            (
                1,
                vec![names("KNOWS"), ids(7), ages()],
                Statement::add_node(slice::from_ref(&knows), &age, &[node(7)]),
            ),
            (2, vec![id(7)], Statement::remove_node(node(7))),
            (
                3,
                vec![id(7), id(8), text("KNOWS"), ages()],
                Statement::add_edge([node(7), node(8)], &knows, &age),
            ),
            (
                4,
                vec![id(7), id(8), text("KNOWS")],
                Statement::remove_edges([node(7), node(8)], &knows),
            ),
            (5, vec![id(7), ages()], Statement::set(node(7), &age)),
            (
                6,
                vec![id(7), names("LIKES")],
                Statement::add_labels(node(7), slice::from_ref(&likes)),
            ),
            (
                7,
                vec![id(7), names("LIKES")],
                Statement::remove_labels(node(7), &[likes]),
            ),
            (
                14,
                vec![text("SELECT $1"), one_seven],
                Statement::new(
                    Text::sql("SELECT $1"),
                    BTreeMap::from([("1".to_owned(), Value::Int64(7))]),
                ),
            ),
            (
                16,
                vec![id(7), id(8)],
                Statement::merge_nodes([node(7), node(8)]),
            ),
            (
                17,
                vec![id(7), id(8), text("KNOWS"), ages()],
                Statement::add_edge_acyclic([node(7), node(8)], &knows, &age),
            ),
        ];
        all.into_iter().for_each(asks_for);
    }

    #[test]
    fn a_frame_asks_for_what_its_tag_reads() {
        let hop = |way: u8, name: &str| [vec![way], names(name)].concat();
        let along = |way, label| Hop {
            labels: vec![name(label)],
            way,
        };
        let knows = name("KNOWS");
        let all = [
            (8, vec![ids(7)], Statement::nodes(&[node(7)])),
            (
                9,
                vec![ids(7), hop(0, "KNOWS")],
                Statement::neighbors(&[node(7)], &along(Way::Out, "KNOWS")),
            ),
            (
                10,
                vec![ids(7), hop(1, "KNOWS")],
                Statement::edges(&[node(7)], &along(Way::In, "KNOWS")),
            ),
            (
                11,
                vec![ids(7), hop(2, "KNOWS")],
                Statement::degrees(&[node(7)], &along(Way::Either, "KNOWS")),
            ),
            (
                12,
                vec![id(7), id(8), text("KNOWS")],
                Statement::linked([node(7), node(8)], &knows),
            ),
            (
                13,
                vec![ids(7), one(), hop(0, "KNOWS")],
                Statement::follow(&[node(7)], &[along(Way::Out, "KNOWS")]),
            ),
            (
                15,
                vec![id(7), id(8), hop(2, "KNOWS")],
                Statement::shortest([node(7), node(8)], &along(Way::Either, "KNOWS")),
            ),
        ];
        all.into_iter().for_each(asks_for);
    }

    #[test]
    fn what_asks_for_nothing_says_why() {
        let null = Value::Null.to_binary_bytes().unwrap();
        for (frame, why) in [
            (vec![], DecodeError::Truncated.into()),
            (vec![19], DecodeError::Tag(19).into()),
            (vec![2, 0], DecodeError::Truncated.into()),
            (
                [vec![0], text("RETURN 1"), null.clone()].concat(),
                DecodeError::Invalid.into(),
            ),
            (
                [vec![14], text("SELECT 1"), null].concat(),
                DecodeError::Invalid.into(),
            ),
            (vec![0, 1, 0, 0, 0, 0xff], DecodeError::Invalid.into()),
            (
                [vec![9], one(), vec![0; 8], vec![3]].concat(),
                DecodeError::Tag(3).into(),
            ),
            (
                [vec![4], vec![0; 16], text("")].concat(),
                Misread::Name(BadName),
            ),
        ] {
            assert_eq!(Statement::decode(&frame), Err(why), "{frame:?}");
        }
    }

    proptest! {
        #[test]
        fn a_frame_of_anything_reads_or_is_refused(frame in vec(any::<u8>(), 0..64)) {
            let _read = Statement::decode(&frame);
        }
    }
}
