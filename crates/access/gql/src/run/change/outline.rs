//! What a query wrote, for one who does not take a program's word for the
//! rest.
//!
//! A program that runs a query itself, as an app does, comes to
//! [`Changes`]. How they change the entries of indexes, and what there was
//! before, the shard that makes them must not believe: it keeps the
//! [`Outline`] alone, what the query wrote, and makes the changes of that
//! again, over the graph as it has it.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use lara_graph::NodeLabel;
use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};
use oleaph_data::{Record, Value as _};
use oleaph_graph::{Change, Ends, GlobalVertexId};

use super::join::join;
use super::refer::confirm;
use super::{Doomed, Triggers, of_edge};
use crate::run::Broken;

use crate::catalog::Catalog;
use crate::catalog::columns::Cell;
use crate::catalog::numbers::{as_named, is_given};
use crate::row::element::{Edge, Owner};
use crate::run::change::reckon::Reckoner;
use crate::run::eval::known::Known;
use crate::run::facts::Facts;
use crate::run::facts::changed::{Changes, Linked, Unlinked, is_new, new_vertex};
use crate::run::facts::held::Want;
use crate::run::fault::Fault;
use crate::run::graph::Graph;

/// What queries wrote: the vertices and edges they add and take away, and
/// what others are from now on.
///
/// The vertices it adds go by numbers that no vertex has, the first by the
/// first of them, and so on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outline {
    added: Vec<New>,
    relabeled: Vec<(GlobalVertexId, Vec<NodeLabel>)>,
    rewritten: Vec<(GlobalVertexId, Record)>,
    removed: Vec<GlobalVertexId>,
    linked: Vec<(Ends, Record)>,
    /// But for those that go with a vertex.
    unlinked: Vec<(Ends, Option<u64>)>,
    /// Edges by the numbers they carry.
    revised: Vec<(Ends, u64, Record)>,
    /// The vertices of which the first is to be the second one too.
    joined: Vec<[GlobalVertexId; 2]>,
    /// What it adds that only the program knows that numbered it: edges with
    /// what they carry, and values of vertices.
    numbered: Vec<Change>,
}

/// The edge that `unlinked` says: its ends, under the label that the graph has
/// it by, and the number that it carries.
fn told(unlinked: &Unlinked) -> (Ends, Option<u64>) {
    let edge = &unlinked.edge;
    (edge.ends(), edge.numbered().map(|told| told.number))
}

/// A vertex to add.
#[derive(Debug, Clone, PartialEq, Eq)]
struct New {
    labels: Vec<NodeLabel>,
    record: Record,
    near: Vec<GlobalVertexId>,
}

impl Outline {
    /// That of `changes`. The vertices they add keep their order.
    #[must_use]
    pub fn of(changes: &Changes) -> Self {
        let numbers: BTreeMap<_, _> = changes
            .added
            .iter()
            .enumerate()
            .filter_map(|(nth, added)| Some((added.vertex, new_vertex(nth)?)))
            .collect();
        let numbered = |vertex| numbers.get(&vertex).copied().unwrap_or(vertex);
        let removed: BTreeSet<_> = changes.removed.iter().copied().collect();
        let stays = |ends: Ends| !removed.contains(&ends.from()) && !removed.contains(&ends.to());
        let rewritten = changes.rewritten.iter();
        let relabeled = rewritten.clone().filter_map(|rewritten| {
            let labels = rewritten.labels.as_ref()?;
            Some((rewritten.vertex, labels.to.clone()))
        });
        let rewritten = rewritten.filter_map(|rewritten| {
            let record = rewritten.record.as_ref()?;
            Some((rewritten.vertex, record.to.clone()))
        });
        let between = |ends: Ends| {
            let [from, to] = [ends.from(), ends.to()].map(numbered);
            Ends::new(from, ends.label(), to)
        };
        let (valued, linked): (Vec<&Linked>, Vec<_>) = changes
            .linked
            .iter()
            .partition(|linked| linked.valued.is_some());
        let linked = linked
            .into_iter()
            .map(|new| (between(new.ends), new.record.clone()));
        let valued = valued.into_iter().filter_map(|new| {
            Some(Change::AddEdgeWithValue {
                ends: between(new.ends),
                value: new.valued?,
            })
        });
        let laid = changes.added.iter();
        let laid = laid.map(|new| (new.vertex, &new.laying));
        let laid = laid.chain(
            changes
                .rewritten
                .iter()
                .map(|old| (old.vertex, &old.laying)),
        );
        let given = laid.flat_map(|(vertex, laying)| laying.of_programs(numbered(vertex)));
        let unlinked = changes.unlinked.iter();
        let unlinked = unlinked.filter(|unlinked| stays(unlinked.edge.ends()));
        let revised = changes.revised.iter().map(|revised| {
            let edge = revised.edge;
            (edge.ends, edge.number, revised.record.to.clone())
        });
        Self {
            added: changes
                .added
                .iter()
                .map(|added| New {
                    labels: added.labels.clone(),
                    record: added.record.clone(),
                    near: added.near.clone(),
                })
                .collect(),
            relabeled: relabeled.collect(),
            rewritten: rewritten.collect(),
            removed: changes.removed.clone(),
            linked: linked.collect(),
            unlinked: unlinked.map(told).collect(),
            revised: revised.collect(),
            joined: Vec::new(),
            numbered: valued.chain(given).collect(),
        }
    }

    /// That `keep` is `other` too from now on, which is gone: as
    /// [`Statement::merge_nodes`](crate::Statement::merge_nodes) has it, of
    /// two that are there.
    #[must_use]
    pub fn merging([keep, other]: [GlobalVertexId; 2]) -> Self {
        Self {
            joined: vec![[keep, other]],
            ..Self::default()
        }
    }

    /// That `vertex` is gone, with every edge at it.
    #[must_use]
    pub fn removing(vertex: GlobalVertexId) -> Self {
        Self {
            removed: vec![vertex],
            ..Self::default()
        }
    }

    /// How many vertices and edges it says something of.
    #[must_use]
    pub fn len(&self) -> usize {
        let vertices = [self.added.len(), self.relabeled.len(), self.rewritten.len()];
        let edges = [self.linked.len(), self.unlinked.len(), self.revised.len()];
        let others = [self.joined.len(), self.numbered.len()];
        let all = vertices.into_iter().chain(edges).chain(others);
        all.fold(self.removed.len(), usize::saturating_add)
    }

    /// Whether it says nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// What it comes to over `graph` as it is now, whose names, tables and
    /// indexes `catalog` has: what the queries themselves would have, and nothing
    /// that no query could.
    ///
    /// # Errors
    ///
    /// [`Broken`]: with [`Fault::Gone`] when it writes something of what is
    /// not there, with [`Fault::Unnamed`] when it goes by a number that the
    /// catalog gave no name, with [`Fault::Breach`] when it would not keep to a
    /// table, and as [`Draft::conclude`](crate::Draft::conclude).
    pub async fn changes<G: Graph>(
        &self,
        graph: &G,
        catalog: &Catalog,
    ) -> Result<Changes, Broken<G::Error>> {
        let mut known = Known::with(graph, Facts::keeping(catalog));
        for new in &self.added {
            let near = new.near.iter().copied();
            let labels = ascending(&new.labels);
            let added = known
                .facts_mut()
                .add_vertex(labels, new.record.clone(), near);
            let _vertex = added.ok_or(Broken::TooMany)?;
        }
        let edges = self.edges();
        let read = known.facts().look(graph, self.wants()).await?;
        known.facts_mut().learn(read)?;
        let between = edges.iter().map(|edge| {
            let ends = edge.ends();
            Ends::new(ends.from(), edge.label(), ends.to())
        });
        let there = known.facts().between(graph, &between.collect()).await?;
        let (there, _lease) = there.all();
        let there: BTreeSet<_> = there.collect();
        if !edges.is_subset(&there) {
            return Err(Fault::Gone.into());
        }
        self.write(known.facts_mut())?;
        let unlinked = self.unlinked().collect();
        let removed = self.removed.iter().copied().collect();
        let gone = Doomed::these(removed, unlinked);
        let _none = gone.delete(&mut known, Triggers::Rest).await?;
        self.link(known.facts_mut())?;
        self.number(known.facts_mut())?;
        join(&mut known, self.joined.iter().copied()).await?;
        // No program is believed that what it wrote keeps to the tables.
        known.facts_mut().retype(&Reckoner::default())?;
        confirm(&mut known).await?;
        let changes = known.facts().changes(&Reckoner::default())?;
        are_named(&changes, catalog)?;
        Ok(changes)
    }

    /// What is to be known of the graph's vertices and edges, but for which
    /// edges there are.
    fn wants(&self) -> BTreeSet<Want> {
        let relabeled = self.relabeled.iter().map(|(vertex, _)| *vertex);
        let rewritten = self.rewritten.iter().map(|(vertex, _)| *vertex);
        // Indexes go by both.
        let written = relabeled.chain(rewritten).flat_map(|vertex| {
            let record = Want::Record(Owner::Node(vertex));
            [(vertex, Want::Vertex(vertex)), (vertex, record)]
        });
        let ends = self
            .linked
            .iter()
            .flat_map(|(ends, _)| [ends.from(), ends.to()]);
        let numbered = self.numbered.iter().flat_map(of_program);
        let others = ends.chain(self.removed.iter().copied());
        let others = others.chain(numbered);
        let others = others.chain(self.joined.iter().flatten().copied());
        let others = others.map(|vertex| (vertex, Want::Vertex(vertex)));
        let wants = written.chain(others);
        let wants = wants.filter(|(vertex, _)| !is_new(*vertex));
        let revised = self.revised.iter();
        let revised = revised.map(|(between, number, _)| Edge::new(*between, *number));
        let revised = revised.map(|edge| Want::Record(Owner::Edge(edge)));
        wants.map(|(_, want)| want).chain(revised).collect()
    }

    /// The edges it takes away or writes properties of.
    fn edges(&self) -> BTreeSet<Edge> {
        let revised = self.revised.iter();
        let revised = revised.map(|(ends, number, _)| Edge::new(*ends, *number));
        self.unlinked().chain(revised).collect()
    }

    /// The edges it takes away: those without a number are told apart by
    /// their place among those alike.
    fn unlinked(&self) -> impl Iterator<Item = Edge> {
        let mut alike = BTreeMap::new();
        self.unlinked.iter().map(move |(ends, number)| {
            let place = alike.entry(*ends).or_insert(0_u64);
            let nth = number.unwrap_or(*place);
            *place = place.saturating_add(1);
            Edge::new(*ends, nth)
        })
    }

    /// Has `facts` have what it writes of the graph's vertices and edges.
    fn write(&self, facts: &mut Facts) -> Result<(), Fault> {
        for (vertex, labels) in &self.relabeled {
            is_old(facts, *vertex)?;
            facts.relabel(*vertex, ascending(labels));
        }
        for (vertex, record) in &self.rewritten {
            is_old(facts, *vertex)?;
            facts.rewrite(Owner::Node(*vertex), record.clone());
        }
        for (ends, number, record) in &self.revised {
            let edge = Edge::new(*ends, *number);
            facts.rewrite(Owner::Edge(edge), of_edge(edge.label(), record.clone())?);
        }
        for vertex in self.removed.iter().chain(self.joined.iter().flatten()) {
            is_old(facts, *vertex)?;
        }
        Ok(())
    }

    /// Has `facts` have the edges it adds.
    fn link(&self, facts: &mut Facts) -> Result<(), Fault> {
        for (ends, record) in &self.linked {
            if !are_there(facts, *ends) {
                return Err(Fault::Gone);
            }
            let label = as_named(ends.label());
            let record = of_edge(label, record.clone())?;
            let _edge = facts.add_edge(Ends::new(ends.from(), label, ends.to()), record, None);
        }
        Ok(())
    }

    /// Has `facts` have what only programs know of.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a kind not named here, or one added later, is no part of an outline"
    )]
    fn number(&self, facts: &mut Facts) -> Result<(), Fault> {
        for change in &self.numbered {
            // Whatever has a name is written as such.
            let change = change.clone().by_number();
            match change.map_err(|_reserved| Fault::EdgeProperties)? {
                Change::AddEdgeWithValue { ends, value } if are_there(facts, ends) => {
                    let _edge = facts.add_edge(ends, Record::default(), Some(value));
                }
                Change::SetProperty {
                    vertex,
                    property,
                    value,
                } if facts.has(vertex) == Some(true) => {
                    facts.give(vertex, vec![Cell::new(property, value)]);
                }
                _ => return Err(Fault::Gone),
            }
        }
        Ok(())
    }

    /// Appends each kind of change in turn, how many there are of it as a
    /// `u32` before them.
    ///
    /// ```text
    /// added:     labels | record | count u32 | near u64 * count
    /// relabeled: vertex u64 | labels
    /// rewritten: vertex u64 | record
    /// removed:   vertex u64
    /// linked:    ends | record
    /// unlinked:  ends | 0, or 1 | number u64
    /// revised:   ends | number u64 | record
    /// joined:    vertex u64 | vertex u64
    /// numbered:  as Change::encode has it
    ///
    /// labels: count u32 | label u16 * count
    /// ends:   from u64 | label u16 | to u64
    /// ```
    ///
    /// with a record length prefixed.
    ///
    /// # Errors
    ///
    /// When there is more of something than a `u32` counts.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_all(out, &self.added, |out, new| {
            put_labels(out, &new.labels)?;
            put_bytes(out, &new.record.to_bytes())?;
            put_vertices(out, &new.near)
        })?;
        put_all(out, &self.relabeled, |out, (vertex, labels)| {
            put_vertex(out, *vertex);
            put_labels(out, labels)
        })?;
        put_all(out, &self.rewritten, |out, (vertex, record)| {
            put_vertex(out, *vertex);
            put_bytes(out, &record.to_bytes())
        })?;
        put_vertices(out, &self.removed)?;
        put_all(out, &self.linked, |out, (ends, record)| {
            ends.encode(out);
            put_bytes(out, &record.to_bytes())
        })?;
        put_all(out, &self.unlinked, |out, (ends, number)| {
            ends.encode(out);
            out.push(u8::from(number.is_some()));
            out.extend(number.iter().flat_map(|number| number.to_le_bytes()));
            Ok(())
        })?;
        put_all(out, &self.revised, |out, (ends, number, record)| {
            ends.encode(out);
            out.extend_from_slice(&number.to_le_bytes());
            put_bytes(out, &record.to_bytes())
        })?;
        put_all(out, &self.joined, |out, [keep, other]| {
            put_vertex(out, *keep);
            put_vertex(out, *other);
            Ok(())
        })?;
        put_all(out, &self.numbered, |out, change| {
            change.encode(out).map_err(io::Error::other)
        })
    }

    /// Reads what [`Self::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When it is anything else.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let outline = Self {
            added: all(&mut reader, |reader| {
                Ok(New {
                    labels: labels(reader)?,
                    record: record(reader)?,
                    near: all(reader, GlobalVertexId::decode)?,
                })
            })?,
            relabeled: all(&mut reader, |reader| {
                Ok((GlobalVertexId::decode(reader)?, labels(reader)?))
            })?,
            rewritten: all(&mut reader, |reader| {
                Ok((GlobalVertexId::decode(reader)?, record(reader)?))
            })?,
            removed: all(&mut reader, GlobalVertexId::decode)?,
            linked: all(&mut reader, |reader| {
                Ok((Ends::decode(reader)?, record(reader)?))
            })?,
            unlinked: all(&mut reader, |reader| {
                let ends = Ends::decode(reader)?;
                let number = match reader.read::<u8>()? {
                    0 => None,
                    1 => Some(reader.read::<u64>()?),
                    other => return Err(DecodeError::Tag(other)),
                };
                Ok((ends, number))
            })?,
            revised: all(&mut reader, |reader| {
                Ok((Ends::decode(reader)?, reader.read()?, record(reader)?))
            })?,
            joined: all(&mut reader, |reader| {
                Ok([
                    GlobalVertexId::decode(reader)?,
                    GlobalVertexId::decode(reader)?,
                ])
            })?,
            numbered: all(&mut reader, Change::decode)?,
        };
        reader.finish()?;
        Ok(outline)
    }
}

/// Nothing, unless `changes` give something a label or a property by a number
/// that `catalog` is to give and gave none.
fn are_named(changes: &Changes, catalog: &Catalog) -> Result<(), Fault> {
    let (no_labels, nothing) = (Vec::new(), Record::default());
    let added = changes.added.iter();
    let labels = added.clone().map(|added| (&no_labels, &added.labels));
    let relabeled = changes.rewritten.iter().flat_map(|one| &one.labels);
    let mut labels = labels
        .chain(relabeled.map(|shift| (&shift.from, &shift.to)))
        .flat_map(|(from, to)| to.iter().filter(|label| !from.contains(label)));
    let mut edges = changes.linked.iter().map(|linked| linked.ends.label());
    let shifts = changes.rewritten.iter().flat_map(|one| &one.record);
    let shifts = shifts.chain(changes.revised.iter().map(|revised| &revised.record));
    let new = added.map(|added| &added.record);
    let new = new.chain(changes.linked.iter().map(|linked| &linked.record));
    let mut properties = new
        .map(|record| (&nothing, record))
        .chain(shifts.map(|shift| (&shift.from, &shift.to)))
        .flat_map(|(from, to)| {
            let all = to.iter().map(|(property, _)| property);
            all.filter(|property| from.get(*property).is_none())
        });
    let are_named = labels
        .all(|label| !is_given(label.id()) || catalog.node_label_name(*label).is_some())
        && edges.all(|label| {
            !is_given(label.id()) || catalog.edge_label_name(as_named(label)).is_some()
        })
        && properties
            .all(|property| !is_given(property.get()) || catalog.property_name(property).is_some());
    are_named.then_some(()).ok_or(Fault::Unnamed)
}

/// Whether both of `ends` are there.
fn are_there(facts: &Facts, ends: Ends) -> bool {
    [ends.from(), ends.to()].map(|end| facts.has(end)) == [Some(true); 2]
}

/// Nothing, unless the graph has no `vertex`: one that is new is written as
/// it is added.
fn is_old(facts: &Facts, vertex: GlobalVertexId) -> Result<(), Fault> {
    let is_there = !is_new(vertex) && facts.has(vertex) == Some(true);
    is_there.then_some(()).ok_or(Fault::Gone)
}

/// `labels` in order, each once.
fn ascending(labels: &[NodeLabel]) -> Vec<NodeLabel> {
    let labels: BTreeSet<_> = labels.iter().copied().collect();
    labels.into_iter().collect()
}

fn put_all<T>(
    out: &mut Vec<u8>,
    all: &[T],
    mut put: impl FnMut(&mut Vec<u8>, &T) -> io::Result<()>,
) -> io::Result<()> {
    put_count(out, all.len())?;
    all.iter().try_for_each(|one| put(out, one))
}

fn put_labels(out: &mut Vec<u8>, labels: &[NodeLabel]) -> io::Result<()> {
    put_all(out, labels, |out, label| {
        out.extend_from_slice(&label.id().to_le_bytes());
        Ok(())
    })
}

fn put_vertex(out: &mut Vec<u8>, vertex: GlobalVertexId) {
    out.extend_from_slice(&vertex.to_bits().to_le_bytes());
}

fn put_vertices(out: &mut Vec<u8>, vertices: &[GlobalVertexId]) -> io::Result<()> {
    put_all(out, vertices, |out, vertex| {
        put_vertex(out, *vertex);
        Ok(())
    })
}

fn all<T>(
    reader: &mut Reader<'_>,
    read: impl Fn(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<Vec<T>, DecodeError> {
    (0..reader.read::<u32>()?).map(|_| read(reader)).collect()
}

fn labels(reader: &mut Reader<'_>) -> Result<Vec<NodeLabel>, DecodeError> {
    all(reader, |reader| reader.read::<u16>().map(NodeLabel::new))
}

fn record(reader: &mut Reader<'_>) -> Result<Record, DecodeError> {
    let bytes = reader.bytes()?.to_vec();
    Record::from_bytes(bytes).map_err(|_| DecodeError::Invalid)
}

/// The vertices that `change`, of what only programs know of, is about.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a kind not named here, or one added later, is no part of an outline"
)]
fn of_program(change: &Change) -> Vec<GlobalVertexId> {
    match change {
        Change::AddEdgeWithValue { ends, .. } => vec![ends.from(), ends.to()],
        Change::SetProperty { vertex, .. } => vec![*vertex],
        _ => Vec::new(),
    }
}
