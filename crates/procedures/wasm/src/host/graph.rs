//! What each host call to the graph does on the call's session.
//!
//! What a procedure asks and is told is typed by numbers and bytes here,
//! as the `graph` interface has it; `oleaph-procedure` gives them types.

use lara_graph::{Direction, EdgeLabel, NodeLabel, ValueKind};
use oleaph_gql::{Outline, RecordOf};
use oleaph_graph::{
    Answer, AnyProperty, Applied, Ask, Change, Degree, EdgeValue, EdgesBetween, EdgesDirected,
    Ends, Failure, Finding, GlobalVertexId, Incident, Labeled, MOST_EDGES, Neighbors, NodeLabels,
    PropertyOf, PropertyType, PropertyValue, Removed, Unkept, is_named,
};
use oleaph_storage::{Access, Call, Calling};

use crate::host::Host;
use crate::host::edit;
use crate::host::oleaph::db::graph::{self, Kind, Refusal, Value};
use crate::host::reach::{MOST_READ, Served, on, vertex};

/// The edge of `label` between the vertices a procedure names.
fn ends(a: u64, b: u64, label: u16) -> Result<Ends, Refusal> {
    Ok(Ends::new(vertex(a)?, EdgeLabel::new(label), vertex(b)?))
}

/// The edges a procedure asks for.
fn neighbors(a: u64, label: u16, direction: graph::Direction) -> Result<Neighbors, Refusal> {
    let direction = match direction {
        graph::Direction::Outgoing => Direction::Outgoing,
        graph::Direction::Incoming => Direction::Incoming,
        graph::Direction::Undirected => Direction::Undirected,
    };
    Ok(Neighbors::new(vertex(a)?, EdgeLabel::new(label), direction))
}

/// What `finding` tells one who asked for an `A`.
fn told<A: Ask>(finding: Finding) -> Result<A::Found, Refusal> {
    A::found(finding?).ok_or(Refusal::Declined)
}

/// Reads what `ask` asks for, unless that is more edges than one call reads.
fn ask<A: Ask>(session: &mut Calling<'_, '_>, ask: A) -> Served<A::Found> {
    ask_within(session, ask, MOST_READ)
}

/// Reads what `ask` asks for, unless that is more than `most` edges.
fn ask_within<A: Ask>(session: &mut Calling<'_, '_>, ask: A, most: usize) -> Served<A::Found> {
    let found = ask_each(session, &[ask], most)?;
    Ok(found.and_then(|mut found| found.pop().ok_or(Refusal::Declined)))
}

/// Reads what each of `asks` asks for, unless that is more than `most` edges
/// between them.
fn ask_each<A: Ask>(
    session: &mut Calling<'_, '_>,
    asks: &[A],
    most: usize,
) -> Served<Vec<A::Found>> {
    let reads: Vec<_> = asks.iter().map(|ask| ask.read()).collect();
    let found = session.read_graph_within(&reads, most)?;
    let found = found.ok_or(Refusal::Crowded);
    Ok(found.and_then(|found| found.into_iter().map(told::<A>).collect()))
}

/// Makes `change`, unless `call` may not write or it goes by the number of a
/// name: what `told` makes of what it did.
fn make<T>(
    session: &mut Calling<'_, '_>,
    call: &Call,
    change: Result<Change, Refusal>,
    told: impl FnOnce(Applied) -> Result<T, Refusal>,
) -> Served<T> {
    if call.access() == Access::Read {
        return Ok(Err(Refusal::ReadOnly));
    }
    let change = change.and_then(|change| Ok(change.by_number()?));
    let change = match change {
        Ok(change) => change,
        Err(refusal) => return Ok(Err(refusal)),
    };
    Ok(match session.change_graph(change)? {
        Answer::Applied(applied) => told(applied),
        Answer::Refused(refusal) => Err(refusal.into()),
        _ => Err(Refusal::Declined),
    })
}

/// Adds a vertex with `labels` near `neighbors`.
fn add_node(
    session: &mut Calling<'_, '_>,
    call: &Call,
    labels: Vec<u16>,
    neighbors: Vec<u64>,
) -> Served<u64> {
    if call.access() == Access::Read {
        return Ok(Err(Refusal::ReadOnly));
    }
    let near: Result<Vec<GlobalVertexId>, Refusal> = neighbors.into_iter().map(vertex).collect();
    let place = match near {
        Ok(near) => session.place(&near)?,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let labels = labels.into_iter().map(NodeLabel::new).collect();
    let change = Ok(Change::PlaceNode { place, labels });
    make(session, call, change, |applied| {
        let Applied::Added(vertex) = applied else {
            return Err(Refusal::Declined);
        };
        Ok(vertex.to_bits())
    })
}

/// Removes `vertex`, with what lies beside the graph of it and of its edges.
///
/// That is looked for only where something goes by a name: a record, or a
/// label that a query gave. All of it is known on the vertex's own shard.
fn remove_node(session: &mut Calling<'_, '_>, call: &Call, vertex: GlobalVertexId) -> Served<()> {
    if call.access() == Access::Read {
        return Ok(Err(Refusal::ReadOnly));
    }
    let labels = match ask(session, NodeLabels::new(vertex))? {
        Ok(labels) => labels,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let most = usize::try_from(MOST_EDGES).unwrap_or(MOST_READ);
    let edges = Incident::removing(vertex);
    let edges = match ask_within(session, edges, most.min(MOST_READ))? {
        Ok(edges) => edges,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let mut numbers = labels.into_iter().map(NodeLabel::id);
    let mut between = edges.into_iter().map(|ends| ends.label().id());
    let is_known = numbers.any(is_named)
        || between.any(is_named)
        || session
            .read_beside(&[RecordOf::vertex(vertex).key()])?
            .iter()
            .any(Option::is_some);
    if !is_known {
        return make(session, call, Ok(Change::RemoveNode(vertex)), done);
    }
    let changed = edit::change(session, call, (&Outline::removing(vertex), 0))?;
    Ok(changed.map(|_none| ()))
}

/// The change that adds an edge between the vertices a procedure names, which
/// carries `value`, if any.
fn linking(ends: Ends, value: Option<Value>) -> Result<Change, Refusal> {
    let Some(value) = value else {
        return Ok(Change::AddEdge(ends));
    };
    let value = EdgeValue::carried(value.kind.into(), &value.bytes).ok_or(Refusal::Unkept)?;
    Ok(Change::AddEdgeWithValue { ends, value })
}

/// The change that gives the vertex a procedure names `value`.
fn setting(node: u64, property: u16, value: &Value) -> Result<Change, Refusal> {
    Ok(Change::SetProperty {
        vertex: vertex(node)?,
        property: AnyProperty::new(property),
        value: PropertyValue::kept(value.kind.into(), &value.bytes)?,
    })
}

/// The change that takes a value of `kind`, `width` bytes wide, away from the
/// vertex a procedure names.
fn unsetting(node: u64, property: u16, kind: Kind, width: u8) -> Result<Change, Refusal> {
    Ok(Change::RemoveProperty {
        vertex: vertex(node)?,
        property: AnyProperty::new(property),
        of: PropertyType::sized(kind.into(), usize::from(width))?,
    })
}

const fn done(applied: Applied) -> Result<(), Refusal> {
    if let Applied::Linked | Applied::Valued(_) | Applied::Removed = applied {
        Ok(())
    } else {
        Err(Refusal::Declined)
    }
}

/// Whether a change took something away.
fn gone(applied: Applied) -> Result<bool, Refusal> {
    let (Applied::Unlinked(removed) | Applied::Unlabeled(removed)) = applied else {
        return Err(Refusal::Declined);
    };
    Ok(removed == Removed::Gone)
}

/// What a change took away from under a property.
fn was(applied: Applied) -> Result<Option<Value>, Refusal> {
    let Applied::Valued(was) = applied else {
        return Err(Refusal::Declined);
    };
    Ok(was.map(kept))
}

/// Whether a change gave a vertex a label it had not.
fn given(applied: Applied) -> Result<bool, Refusal> {
    let Applied::Labeled(labeled) = applied else {
        return Err(Refusal::Declined);
    };
    Ok(labeled == Labeled::New)
}

/// What an edge carries, as a procedure is told.
fn carried(value: EdgeValue) -> Value {
    Value {
        kind: value.value_type().kind().into(),
        bytes: value.bytes().to_vec(),
    }
}

/// What a vertex has under a property, as a procedure is told.
fn kept(value: PropertyValue) -> Value {
    Value {
        kind: value.value_type().kind().into(),
        bytes: value.bytes().to_vec(),
    }
}

impl graph::Host for Host {
    async fn add_node(&mut self, labels: Vec<u16>, neighbors: Vec<u64>) -> Result<u64, Refusal> {
        on(self.mailbox(), move |session, call| {
            add_node(session, call, labels, neighbors)
        })
        .await
    }

    async fn remove_node(&mut self, node: u64) -> Result<(), Refusal> {
        let vertex = vertex(node)?;
        on(self.mailbox(), move |session, call| {
            remove_node(session, call, vertex)
        })
        .await
    }

    async fn merge_nodes(&mut self, keep: u64, other: u64) -> Result<(), Refusal> {
        let outline = Outline::merging([vertex(keep)?, vertex(other)?]);
        on(self.mailbox(), move |session, call| {
            let changed = edit::change(session, call, (&outline, 0))?;
            Ok(changed.map(|_none| ()))
        })
        .await
    }

    async fn add_edge(
        &mut self,
        a: u64,
        b: u64,
        label: u16,
        value: Option<Value>,
    ) -> Result<(), Refusal> {
        let change = ends(a, b, label).and_then(|ends| linking(ends, value));
        on(self.mailbox(), move |session, call| {
            make(session, call, change, done)
        })
        .await
    }

    async fn remove_edge(&mut self, a: u64, b: u64, label: u16) -> Result<bool, Refusal> {
        let change = ends(a, b, label).map(Change::RemoveEdge);
        on(self.mailbox(), move |session, call| {
            make(session, call, change, gone)
        })
        .await
    }

    async fn set_property(
        &mut self,
        node: u64,
        property: u16,
        value: Value,
    ) -> Result<(), Refusal> {
        let change = setting(node, property, &value);
        on(self.mailbox(), move |session, call| {
            make(session, call, change, done)
        })
        .await
    }

    async fn remove_property(
        &mut self,
        node: u64,
        property: u16,
        kind: Kind,
        width: u8,
    ) -> Result<Option<Value>, Refusal> {
        let change = unsetting(node, property, kind, width);
        on(self.mailbox(), move |session, call| {
            make(session, call, change, was)
        })
        .await
    }

    async fn add_node_label(&mut self, node: u64, label: u16) -> Result<bool, Refusal> {
        let label = NodeLabel::new(label);
        let change = vertex(node).map(|vertex| Change::AddNodeLabel { vertex, label });
        on(self.mailbox(), move |session, call| {
            make(session, call, change, given)
        })
        .await
    }

    async fn remove_node_label(&mut self, node: u64, label: u16) -> Result<bool, Refusal> {
        let label = NodeLabel::new(label);
        let change = vertex(node).map(|vertex| Change::RemoveNodeLabel { vertex, label });
        on(self.mailbox(), move |session, call| {
            make(session, call, change, gone)
        })
        .await
    }

    async fn neighbors_directed(
        &mut self,
        a: u64,
        label: u16,
        direction: graph::Direction,
    ) -> Result<Vec<u64>, Refusal> {
        let of = neighbors(a, label, direction)?;
        let found = on(self.mailbox(), move |session, _| ask(session, of)).await?;
        Ok(found.into_iter().map(GlobalVertexId::to_bits).collect())
    }

    async fn neighbors_each(
        &mut self,
        nodes: Vec<u64>,
        label: u16,
        direction: graph::Direction,
    ) -> Result<Vec<Vec<u64>>, Refusal> {
        let each = nodes.into_iter().map(|a| neighbors(a, label, direction));
        let each = each.collect::<Result<Vec<_>, _>>()?;
        let found = on(self.mailbox(), move |session, _| {
            ask_each(session, &each, MOST_READ)
        })
        .await?;
        let bits = |near: Vec<_>| near.into_iter().map(GlobalVertexId::to_bits).collect();
        Ok(found.into_iter().map(bits).collect())
    }

    async fn edges_directed(
        &mut self,
        a: u64,
        label: u16,
        direction: graph::Direction,
    ) -> Result<Vec<(u64, Option<Value>)>, Refusal> {
        let of = neighbors(a, label, direction)?;
        let found = on(self.mailbox(), move |session, _| {
            ask(session, EdgesDirected::new(of))
        })
        .await?;
        let edge =
            |(b, value): (GlobalVertexId, Option<EdgeValue>)| (b.to_bits(), value.map(carried));
        Ok(found.into_iter().map(edge).collect())
    }

    async fn edges_between(
        &mut self,
        a: u64,
        b: u64,
        label: u16,
    ) -> Result<Vec<Option<Value>>, Refusal> {
        let between = EdgesBetween::new(ends(a, b, label)?);
        let found = on(self.mailbox(), move |session, _| ask(session, between)).await?;
        Ok(found.into_iter().map(|value| value.map(carried)).collect())
    }

    async fn degree(
        &mut self,
        a: u64,
        label: u16,
        direction: graph::Direction,
    ) -> Result<u32, Refusal> {
        let degree = Degree::new(neighbors(a, label, direction)?);
        on(self.mailbox(), move |session, _| ask(session, degree)).await
    }

    async fn property(&mut self, node: u64, property: u16) -> Result<Option<Value>, Refusal> {
        let of = PropertyOf::new(vertex(node)?, AnyProperty::new(property));
        let found = on(self.mailbox(), move |session, _| ask(session, of)).await?;
        Ok(found.map(kept))
    }

    async fn node_labels(&mut self, node: u64) -> Result<Vec<u16>, Refusal> {
        let of = NodeLabels::new(vertex(node)?);
        let found = on(self.mailbox(), move |session, _| ask(session, of)).await?;
        Ok(found.into_iter().map(NodeLabel::id).collect())
    }

    async fn properties_each(
        &mut self,
        nodes: Vec<u64>,
        property: u16,
    ) -> Result<Vec<Option<Value>>, Refusal> {
        let property = AnyProperty::new(property);
        let each = nodes
            .into_iter()
            .map(|node| Ok(PropertyOf::new(vertex(node)?, property)));
        let each = each.collect::<Result<Vec<_>, Refusal>>()?;
        let found = on(self.mailbox(), move |session, _| {
            ask_each(session, &each, MOST_READ)
        })
        .await?;
        Ok(found.into_iter().map(|value| value.map(kept)).collect())
    }

    async fn node_labels_each(&mut self, nodes: Vec<u64>) -> Result<Vec<Vec<u16>>, Refusal> {
        let each = nodes
            .into_iter()
            .map(|node| Ok(NodeLabels::new(vertex(node)?)));
        let each = each.collect::<Result<Vec<_>, Refusal>>()?;
        let found = on(self.mailbox(), move |session, _| {
            ask_each(session, &each, MOST_READ)
        })
        .await?;
        let ids = |labels: Vec<_>| labels.into_iter().map(NodeLabel::id).collect();
        Ok(found.into_iter().map(ids).collect())
    }
}

impl From<oleaph_graph::Refusal> for Refusal {
    fn from(refusal: oleaph_graph::Refusal) -> Self {
        use oleaph_graph::Refusal as Told;
        match refusal {
            // A partition of the shard's own that holds nothing yet.
            Told::Unheld(_) | Told::Ghost(_) => Self::Missing,
            Told::ReservedLabel | Told::ReservedProperty => Self::Reserved,
            Told::Crowded(_) => Self::Crowded,
            Told::Failed { failure, .. } => match failure {
                Failure::Full => Self::Full,
                Failure::Missing => Self::Missing,
                Failure::Mistyped => Self::Mistyped,
                Failure::Damaged | Failure::Declined | _ => Self::Declined,
            },
            Told::Held(_) | Told::Absent | Told::Scattered(_) | _ => Self::Declined,
        }
    }
}

impl From<Unkept> for Refusal {
    fn from(_unkept: Unkept) -> Self {
        Self::Unkept
    }
}

impl From<Kind> for ValueKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::RawBytes => Self::RawBytes,
            Kind::Bool => Self::Bool,
            Kind::Unsigned => Self::Unsigned,
            Kind::Signed => Self::Signed,
            Kind::Float => Self::Float,
            Kind::Custom => Self::Custom,
        }
    }
}

impl From<ValueKind> for Kind {
    fn from(kind: ValueKind) -> Self {
        match kind {
            ValueKind::RawBytes => Self::RawBytes,
            ValueKind::Bool => Self::Bool,
            ValueKind::Unsigned => Self::Unsigned,
            ValueKind::Signed => Self::Signed,
            ValueKind::Float => Self::Float,
            ValueKind::Custom | _ => Self::Custom,
        }
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeId;
    use oleaph_graph::{Applied, GlobalVertexId, Vgp};

    use super::done;
    use crate::host::oleaph::db::graph::Refusal;

    #[test]
    fn a_change_that_tells_nothing_is_done_or_was_another() {
        assert!(matches!(done(Applied::Linked), Ok(())));
        let vertex = GlobalVertexId::new(Vgp::new(1), NodeId::new(0));
        let another = done(Applied::Added(vertex));
        assert!(matches!(another, Err(Refusal::Declined)));
    }
}
