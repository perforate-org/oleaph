//! Having what a graph has already keep to a table that is declared of it.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::EdgeLabel;
use oleaph_data::{PropertyId, Record};
use oleaph_graph::{Ends, GlobalVertexId};
use oleaph_shares::Room;

use super::kept;
use super::meet::meet;
use super::refer::hold;
use crate::catalog::Catalog;
use crate::catalog::index::entry::Seen;
use crate::catalog::index::part::Reckons as _;
use crate::catalog::table::alteration::Alteration;
use crate::catalog::table::preset::Mint;
use crate::catalog::table::rules::worked;
use crate::catalog::table::sequence::Sequence;
use crate::catalog::table::{Rows, Table};
use crate::plan::given::told;
use crate::plan::lower;
use crate::plan::{Along, Taken};
use crate::row::element::Owner;
use crate::run::Broken;
use crate::run::change::reckon::Reckoner;
use crate::run::eval::known::Known;
use crate::run::eval::{Sight, constant};
use crate::run::facts::changed::Changes;
use crate::run::facts::held::Want;
use crate::run::facts::{Facts, Staying};
use crate::run::fault::Fault;
use crate::run::graph::Graph;

/// Some of what a table may be of.
#[derive(Debug, Clone, Copy)]
#[expect(clippy::exhaustive_enums, reason = "a graph has nothing else")]
pub enum Part<'a> {
    /// These vertices.
    Nodes(&'a [GlobalVertexId]),
    /// All edges between each two of these, by their label.
    Edges(&'a [Ends]),
}

/// What the columns of a table that have a default have by it.
type Presets = Vec<(PropertyId, Vec<u8>)>;

/// The greatest number that a row has already, by what numbers them.
type Greatest = BTreeMap<Sequence, i64>;

/// What the columns of a table have made for its rows.
#[derive(Debug, Default)]
struct Mints {
    /// What rows get where they have nothing.
    given: BTreeMap<Owner, Presets>,
    greatest: Greatest,
}

/// What it takes to have some of a graph keep to a table.
#[derive(Debug)]
#[non_exhaustive]
pub struct Adapted {
    changes: Changes,
    greatest: Greatest,
    staying: Staying,
}

impl Adapted {
    /// What is to change, and the memory for that: hold it while that is being
    /// changed.
    pub fn into_changes(self) -> (Changes, Staying) {
        (self.changes, self.staying)
    }

    /// The greatest number that a row has already where the table numbers
    /// them, which the sequence knows nothing of.
    #[must_use]
    pub const fn greatest(&self) -> &BTreeMap<Sequence, i64> {
        &self.greatest
    }
}

/// What has each in `part` that is a row of the table of `rows`
/// in `catalog` keep to it, by what `graph` has, which takes its memory of `room`.
///
/// Its values become ones of the types of the columns, and it gets the
/// defaults where it has nothing. There are none when the table is not there
/// any more, or goes.
///
/// # Errors
///
/// [`Broken`]: with [`Fault::Breach`] when one cannot keep to it.
pub async fn adapt<G: Graph>(
    (graph, room): (&G, &Room),
    (catalog, rows): (&Catalog, Rows),
    part: Part<'_>,
) -> Result<Adapted, Broken<G::Error>> {
    let mut known = Known::with(graph, Facts::keeping(catalog).in_room(room));
    let owners = match part {
        Part::Nodes(vertices) => {
            let wants = vertices.iter().map(|vertex| Want::Vertex(*vertex));
            known.facts_mut().find(graph, wants.collect()).await?;
            let owners = vertices.iter().copied().map(Owner::Node);
            owners.collect::<BTreeSet<_>>()
        }
        Part::Edges(ends) => {
            let ends = ends.iter().copied().collect();
            let edges = known.facts().between(graph, &ends).await?;
            let (edges, _lease) = edges.all();
            edges.map(Owner::Edge).collect()
        }
    };
    let greatest = adapt_all(&mut known, (catalog, rows), &owners).await?;
    Ok(Adapted {
        changes: known.facts().changes(&Reckoner::default())?,
        greatest,
        staying: known.facts_mut().staying(),
    })
}

/// As [`adapt`], of `owners`, all that is `known`: the greatest numbers alone.
pub(super) async fn adapt_all<G: Graph>(
    known: &mut Known<'_, G>,
    (catalog, rows): (&Catalog, Rows),
    owners: &BTreeSet<Owner>,
) -> Result<Greatest, Broken<G::Error>> {
    if catalog.table(rows).is_none_or(Table::is_leaving) {
        return Ok(Greatest::new());
    }
    let presets = presets(catalog, rows)?;
    let mints = mint(known, (catalog, rows), owners).await?;
    let adapted = known.settle(|sight| {
        let reckoner = Reckoner::default();
        let all = owners.iter().map(|owner| {
            let made = mints.given.get(owner).into_iter().flatten();
            adapted(
                (sight, &reckoner),
                *owner,
                (rows, presets.iter().chain(made)),
            )
        });
        all.collect::<Result<Vec<_>, _>>()
    });
    for (owner, record) in adapted.await?.into_iter().flatten() {
        known.facts_mut().rewrite(owner, record);
    }
    let vertices = owners.iter().filter_map(|owner| owner.vertex());
    hold(known, rows, vertices).await?;
    Ok(mints.greatest)
}

/// Has each of `owners` that is a row of the table of `rows`, all of which are `known`, have
/// in a column what `altered` says of what it has now.
pub(super) async fn work_all<G: Graph>(
    known: &mut Known<'_, G>,
    (rows, altered): (Rows, &Alteration),
    owners: &BTreeSet<Owner>,
) -> Result<(), Broken<G::Error>> {
    let Some(by) = altered.by() else {
        return Ok(());
    };
    let worked = known.settle(|sight| {
        let reckoner = Reckoner::default();
        let all = owners.iter().filter_map(|owner| {
            let (_, held) = match row(sight, *owner, rows).transpose()? {
                Ok(held) => held,
                Err(fault) => return Some(Err(fault)),
            };
            let value = reckoner.value(by, held);
            let whole = value.and_then(|value| Ok(worked(rows, altered.after(), (held, &value))?));
            Some(whole.map(|whole| (*owner, whole)))
        });
        all.collect::<Result<Vec<_>, Fault>>()
    });
    for (owner, record) in worked.await? {
        known.facts_mut().rewrite(owner, record);
    }
    Ok(())
}

/// The two ends of each edge of `label` that leaves one of `vertices`, by
/// what `graph` has, which takes its memory of `room` as it is read.
///
/// # Errors
///
/// [`Broken`].
pub async fn ends_from<G: Graph>(
    (graph, room): (&G, &Room),
    label: EdgeLabel,
    vertices: &[GlobalVertexId],
) -> Result<BTreeSet<Ends>, Broken<G::Error>> {
    let vertices = vertices.iter().copied().collect();
    let taken = Taken::Of(label);
    let facts = Facts::default().in_room(room);
    let edges = facts.edges(graph, &vertices, Along::Out, &taken).await?;
    let (edges, _lease) = edges.all();
    let ends = edges.map(|edge| Ends::new(edge.from(), label, edge.to()));
    Ok(ends.collect())
}

/// What is made for those of `owners` which are rows of the table of `rows`
/// and lack it, as `catalog` has it.
async fn mint<G: Graph>(
    known: &mut Known<'_, G>,
    (catalog, rows): (&Catalog, Rows),
    owners: &BTreeSet<Owner>,
) -> Result<Mints, Broken<G::Error>> {
    let mut mints = Mints::default();
    let columns = catalog.table(rows).into_iter().flat_map(Table::new_columns);
    let columns = columns.filter_map(|column| Some((column, column.mint(rows)?)));
    for (column, mint) in columns {
        let property = column.property();
        let all = known.settle(|sight| {
            let held = owners.iter().filter_map(|owner| {
                let row = row(sight, *owner, rows).transpose()?;
                Some(row.map(|(_, held)| (*owner, held.get(property).map(<[u8]>::to_vec))))
            });
            held.collect::<Result<Vec<_>, _>>()
        });
        let (having, lacking): (Vec<_>, Vec<_>) =
            all.await?.into_iter().partition(|(_, held)| held.is_some());
        if let Mint::Number(sequence) = mint {
            let having = having.into_iter().filter_map(|(_, held)| held);
            let greatest = sequence.last_of(having.filter_map(|held| column.number(&held)));
            let greatest = greatest.map(|greatest| (sequence, greatest));
            mints.greatest.extend(greatest);
        }
        if lacking.is_empty() {
            continue;
        }
        let (graph, _) = known.parts();
        let made = super::draw::minted(graph, mint, lacking.len()).await?;
        for ((owner, _), value) in lacking.into_iter().zip(made) {
            let bytes = kept(&value)?;
            let given = mints.given.entry(owner).or_default();
            given.extend(bytes.map(|bytes| (property, bytes)));
        }
    }
    Ok(mints)
}

/// The defaults of the new columns of the table of `rows`, as `catalog` has
/// it, but for what is made for each row. A row that has nothing in one of the
/// others was to have nothing.
fn presets(catalog: &Catalog, rows: Rows) -> Result<Presets, Fault> {
    let mut presets = Vec::new();
    let at = catalog.table(rows).and_then(Table::widened_at);
    let known = at.map(told).unwrap_or_default();
    for column in catalog.table(rows).into_iter().flat_map(Table::new_columns) {
        let Some(preset) = column.preset() else {
            continue;
        };
        // It could be computed as it was declared, unless it says what time
        // it is and that is not known: that a row was there before its table
        // says nothing of when.
        let preset = lower::preset(preset, catalog, &known).ok();
        let value = preset.as_ref().map(constant).transpose()?;
        let bytes = value.as_ref().map(kept).transpose()?.flatten();
        presets.extend(bytes.map(|bytes| (column.property(), bytes)));
    }
    Ok(presets)
}

/// `owner` and what it keeps, unless it is no row of the table of `rows`.
fn row<'s>(
    sight: &'s Sight<'_>,
    owner: Owner,
    rows: Rows,
) -> Result<Option<(Seen<'s>, &'s Record)>, Fault> {
    let facts = sight.facts();
    if let Owner::Node(vertex) = owner
        && facts.has(vertex) != Some(true)
    {
        return Ok(None);
    }
    sight.keep(owner)?;
    let Some((_, now)) = facts.shift(owner) else {
        return Ok(None);
    };
    let (Seen::Node(_, held) | Seen::Edge(_, held)) = now;
    let is_row = match (rows, now) {
        (Rows::Nodes(label), Seen::Node(labels, _)) => labels.contains(&label),
        (Rows::Edges(label), Seen::Edge(carried, _)) => label == carried,
        (Rows::Nodes(_), Seen::Edge(..)) | (Rows::Edges(_), Seen::Node(..)) => false,
    };
    Ok(is_row.then_some((now, held)))
}

/// `owner` with what it is to keep, unless it is no row of the table of
/// `rows`, whose defaults are `presets`, or as it is to be.
fn adapted<'p>(
    (sight, reckoner): (&Sight<'_>, &Reckoner),
    owner: Owner,
    (rows, presets): (Rows, impl Iterator<Item = &'p (PropertyId, Vec<u8>)>),
) -> Result<Option<(Owner, Record)>, Fault> {
    let Some((now, held)) = row(sight, owner, rows)? else {
        return Ok(None);
    };
    let missing = presets.filter(|(property, _)| held.get(*property).is_none());
    let values = held
        .iter()
        .map(|(property, value)| (property, value.to_vec()));
    let whole = Record::of(values.chain(missing.cloned())).map_err(|_| Fault::NotKept)?;
    let whole = sight.facts().adapted(rows, (now, whole), reckoner)?;
    // It was there before: which of the rows does not meet it is of no matter.
    let met = meet(reckoner, sight.facts().unmet(rows, &whole));
    met.map_err(|fault| {
        if let Fault::Breach(breach) = fault {
            Fault::Breach(breach.unheld())
        } else {
            fault
        }
    })?;
    if let Owner::Edge(edge) = owner {
        super::conform::joins(sight, edge)??;
    }
    Ok((whole != *held).then_some((owner, whole)))
}
