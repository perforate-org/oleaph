//! The system's tables as a graph of vertices alone, which has the rows of
//! each once something is read of it.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::{Arc, OnceLock};

use lara_graph::{NodeId, NodeLabel};
use leaph_gql::Value;
use oleaph_codec::Order;
use oleaph_data::{Record, Value as _};
use oleaph_graph::{Ask, Found, GlobalVertexId, GraphRead, Refusal, Vgp};

use crate::catalog::index::entry::{Seen, Stretch};
use crate::catalog::system::{Lore, Sheet, System, names, property};
use crate::run::graph::{Distance, Graph, Listing, Page, Paged, RecordOf};

/// The rows of one table, and what its indexes have of them.
#[derive(Debug, Default)]
struct Table {
    records: Vec<Record>,
    entries: BTreeMap<Vec<u8>, Vec<u8>>,
}

/// The tables. The rows of one are the vertices of the partition that has the
/// number of its label.
#[derive(Debug)]
pub(super) struct Held {
    lore: Arc<dyn Lore>,
    tables: BTreeMap<NodeLabel, OnceLock<Table>>,
}

/// The partition of the rows that carry `label`.
const fn partition(label: NodeLabel) -> Vgp {
    // The names are given their numbers from there on.
    Vgp::new(label.id() & !GIVEN)
}

/// The label of the rows in `partition`.
const fn label(partition: Vgp) -> NodeLabel {
    NodeLabel::new(partition.get() | GIVEN)
}

/// What sets the numbers apart that a catalog gives.
const GIVEN: u16 = 1 << 15;

/// The `nth` row of those that carry `label`.
fn row(label: NodeLabel, nth: usize) -> Option<GlobalVertexId> {
    let number = NodeId::new(u32::try_from(nth).ok()?);
    Some(GlobalVertexId::new(partition(label), number))
}

impl Table {
    /// The one whose rows carry `label` and are those of `sheet`.
    fn new(label: NodeLabel, sheet: &Sheet) -> Self {
        let mut known = BTreeMap::new();
        let mut table = Self::default();
        for (nth, values) in sheet.rows().enumerate() {
            let kept = values.iter().filter_map(|(column, value)| {
                let property = known.entry(*column).or_insert_with(|| property(column));
                let is_there = *value != Value::Null;
                Some((
                    (*property)?,
                    is_there.then(|| value.to_binary_bytes().ok())??,
                ))
            });
            let record = Record::of(kept).unwrap_or_default();
            table.enter(label, nth, &record);
            table.records.push(record);
        }
        table
    }

    /// Has the indexes find the `nth` row, which keeps `record`.
    fn enter(&mut self, label: NodeLabel, nth: usize, record: &Record) {
        let seen = Seen::Node(&[label], record);
        let gained = names().entered(seen).unwrap_or_default();
        let entries = gained.iter().zip(row(label, nth).into_iter().cycle());
        self.entries
            .extend(entries.map(|(place, vertex)| place.entry(vertex)));
    }

    /// What the `nth` row keeps.
    fn record(&self, nth: usize) -> Option<&Record> {
        self.records.get(nth)
    }

    /// How many rows there are.
    const fn count(&self) -> usize {
        self.records.len()
    }

    /// The entries in `stretch`, in key order.
    fn within(
        &self,
        stretch: &Stretch,
    ) -> impl DoubleEndedIterator<Item = (Vec<u8>, Vec<u8>)> + use<'_> {
        let Stretch { start, end } = stretch.clone();
        // Of one that ends before it starts there is no range.
        let end = end.max(start.clone());
        let entries = self.entries.range(start..end);
        entries.map(|(key, value)| (key.clone(), value.clone()))
    }
}

impl Held {
    /// Those whose rows `lore` knows.
    pub(super) fn new(lore: Arc<dyn Lore>) -> Self {
        let labels = System::get().labels();
        Self {
            lore,
            tables: labels.map(|label| (label, OnceLock::new())).collect(),
        }
    }

    /// The table whose rows carry `label`.
    fn table(&self, label: NodeLabel) -> Option<&Table> {
        let known = System::get().table(label)?;
        let held = self.tables.get(&label)?;
        Some(held.get_or_init(|| Table::new(label, &self.lore.rows(known))))
    }

    /// What `vertex` keeps, if it is one.
    fn record(&self, vertex: GlobalVertexId) -> Option<&Record> {
        let nth = usize::try_from(vertex.to_bits() & u64::from(u32::MAX)).ok()?;
        self.table(label(vertex.vgp()))?.record(nth)
    }

    /// The rows that carry `label`.
    fn rows(&self, label: NodeLabel) -> impl Iterator<Item = GlobalVertexId> {
        let held = self.table(label).map_or(0, Table::count);
        (0..held).filter_map(move |nth| row(label, nth))
    }

    /// The entries in `stretch`, in key order.
    fn entries(
        &self,
        stretch: &Stretch,
    ) -> impl DoubleEndedIterator<Item = (Vec<u8>, Vec<u8>)> + use<'_> {
        let label = System::get().indexed_in(stretch);
        let table = label.and_then(|label| self.table(label));
        let entries = table.map(|table| table.within(stretch));
        entries.into_iter().flatten()
    }

    /// What `read` finds.
    fn find(&self, read: &GraphRead) -> Found {
        if let GraphRead::Labels(vertex) = *read {
            let is_there = self.record(vertex).is_some();
            let label = is_there.then(|| label(vertex.vgp()));
            Found::Labels(label.into_iter().collect())
        } else {
            // There are no edges.
            Found::Neighbors(Vec::new())
        }
    }
}

impl Graph for Held {
    type Error = Infallible;

    const DISTANCE: Distance = Distance::Near;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Infallible> {
        let found = asks.iter().map(|ask| {
            let found = A::found(self.find(&ask.read()));
            found.ok_or(Refusal::Absent)
        });
        Ok(found.collect())
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Infallible> {
        let held = records.iter().map(|record| {
            let vertex = GlobalVertexId::from_bits(record.parts().0)?;
            Some(self.record(vertex)?.to_bytes())
        });
        Ok(held.collect())
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Infallible> {
        let mut vertices = Vec::new();
        for known in self.tables.keys() {
            if label.is_none_or(|label| label == *known) {
                vertices.extend(self.rows(*known));
            }
        }
        Ok(vertices)
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, Infallible> {
        let entries = stretches
            .iter()
            .map(|stretch| self.entries(stretch).collect());
        Ok(Listing {
            mark: names().mark(),
            entries: entries.collect(),
        })
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Infallible> {
        let found = pages.iter().map(|page| {
            let entries = self.entries(&page.stretch);
            let most = usize::try_from(page.most).unwrap_or(usize::MAX);
            Paged {
                mark: names().mark(),
                entries: match page.order {
                    Order::Ascending => entries.take(most).collect(),
                    Order::Descending => entries.rev().take(most).collect(),
                },
            }
        });
        Ok(found.collect())
    }
}
