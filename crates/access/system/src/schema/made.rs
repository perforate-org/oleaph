//! How what a catalog declares becomes what `PostgreSQL` would keep.

pub(super) mod routine;
mod shown;
pub(super) mod trigger;

use std::collections::BTreeMap;

use oleaph_data::PropertyId;
use oleaph_gql::{
    Action, Actions, By, Carriers, Catalog, Checked, Column as Declared, Condition, Direction,
    Domain as Confined, End, Filling as Given, Giving, Index as Indexed, IndexId, IndexPart, Key,
    Name, Need, Nulls, Orphan, Phase, Rank, Reference, Rows, Separate, Sequence as Counter, Sorted,
    Table, Uuids,
};

use super::column::{Column, Filling, Identity};
use super::constraint::{Constraint, Named, Rule};
use super::domain::Domain;
use super::enumerated::{Enumerated, Labels};
use super::index::{Along, Index, Role};
use super::relation::{Relation, Shape};
use super::sequence::{Sequence, Tie};
use super::typed::{Domained, Typed};
use crate::home::{Placed, Searched};
use crate::kind::Kind;
use crate::object::{Oid, Sort};
use crate::said::{ENDS, literal};
use crate::scalar::Scalar;

/// What there is to make relations of.
#[derive(Debug, Clone, Copy)]
pub(super) struct Ground<'c> {
    catalog: &'c Catalog,
    /// The enumerated types that it declares.
    types: &'c [Enumerated],
    searched: &'c Searched,
}

impl<'c> Ground<'c> {
    /// That of `catalog`, whose enumerated types are `types`, where names are
    /// looked for as `searched` says.
    pub(super) const fn new(
        catalog: &'c Catalog,
        types: &'c [Enumerated],
        searched: &'c Searched,
    ) -> Self {
        Self {
            catalog,
            types,
            searched,
        }
    }

    /// Where what the catalog calls `name` is.
    fn placed(&self, name: &Name) -> Placed {
        Placed::of(name, self.catalog)
    }

    /// What the catalog calls `name`, but for its schema.
    fn own(&self, name: &Name) -> String {
        self.placed(name).name().to_owned()
    }

    /// The domain that the catalog calls `name`, and those that it is one of, each one of
    /// the next.
    fn chain(&self, name: Option<&'c Name>) -> Vec<Domained> {
        let of = |called: &Name| {
            let mut domains = self.catalog.confined();
            domains.find(|(own, _)| *own == called)
        };
        let chain = std::iter::successors(name.and_then(of), |(_, domain)| of(domain.over()?));
        let chain = chain.filter_map(|(called, domain)| {
            let typed = self.typed(called, domain)?;
            Some(Domained::new(typed, domain.need()))
        });
        chain.collect()
    }

    /// What `domain` is called, which the catalog calls `name`; `None` when there have been
    /// too many changes to tell it from others.
    fn typed(&self, name: &Name, domain: &Confined) -> Option<Typed> {
        let placed = self.placed(name);
        let spoken = self.searched.spoken(&placed);
        Some(Typed::new(Oid::since(domain.since())?, placed, spoken))
    }
}

/// The domains that the catalog of `ground` declares, and what their values keep to.
pub(super) fn confined(ground: Ground<'_>) -> (Vec<Domain>, Vec<Constraint>) {
    let domains = ground.catalog.confined().filter_map(|(name, declared)| {
        let kind = Kind::of(declared.kind());
        let value = Column::new(0, String::new(), kind)
            .labelled(Labels::of(declared.kind(), ground.types))
            .confined(ground.chain(declared.over()))
            .needed(declared.need());
        let says = declared.filling().and_then(|given| match given {
            Given::Written(expression, written) => {
                value.said(expression, &ground.searched.expressed(written))
            }
            Given::Uuid(uuids) => Some(drawn(uuids).to_owned()),
            Given::Number(_) | Given::Next(_) | Given::Computed(_) => None,
        });
        let filling = says.map(|says| Filling::Default(Oid::NONE, says));
        let typed = ground.typed(name, declared)?;
        Some((Domain::new(name, typed, value.filled(filling)), declared))
    });
    let domains: Vec<_> = domains.collect();
    let checks = domains.iter().flat_map(|(domain, declared)| {
        let checks = declared.checks().iter();
        checks.map(move |check| (domain.typed(), check))
    });
    let checks = checks.enumerate().filter_map(|(nth, (typed, check))| {
        let known = (Oid::of_rule(nth)?, check.name().as_str().to_owned());
        let of = (typed.oid(), typed.placed().clone());
        let written = ground.searched.expressed(check.written());
        Some(Constraint::confining(known, of, written))
    });
    let checks = checks.collect();
    (
        domains.into_iter().map(|(domain, _)| domain).collect(),
        checks,
    )
}

/// What a statement says that has each row draw one of `uuids`.
const fn drawn(uuids: Uuids) -> &'static str {
    match uuids {
        Uuids::Random => "gen_random_uuid()",
        Uuids::Timely => "uuidv7()",
    }
}

/// A table that is declared.
#[derive(Debug, Clone, Copy)]
struct Source<'c> {
    ground: Ground<'c>,
    rows: Rows,
    table: &'c Table,
}

/// The relations that the catalog of `ground` declares, and what their rows keep
/// to.
pub(super) fn made(ground: Ground<'_>) -> (Vec<Relation>, Vec<Constraint>) {
    let catalog = ground.catalog;
    let tables = catalog.standing().map(|(rows, table)| Source {
        ground,
        rows,
        table,
    });
    let mut relations = Vec::new();
    let mut constraints = Vec::new();
    for table in tables {
        // There are too few to be left out.
        let Some(made) = table.relations() else {
            continue;
        };
        constraints.extend(table.constraints());
        relations.extend(made);
    }
    let filled = catalog.standing().filter_map(|(rows, table)| {
        let id = Source {
            ground,
            rows,
            table,
        }
        .id()?;
        let view = shown::filling((rows, table), ground, &relations)?;
        Some((id, (view, table.openness())))
    });
    let mut filled: BTreeMap<_, _> = filled.collect();
    for relation in &mut relations {
        if let Some((view, openness)) = filled.remove(&relation.id()) {
            relation.keep(view, openness);
        }
    }
    let separate = catalog.separate();
    relations.extend(separate.filter_map(|(name, of)| counting(ground, name, of)));
    let views = catalog.views();
    let views: Vec<_> = views
        .filter_map(|view| shown::shown(view, ground, &relations))
        .collect();
    relations.extend(views);
    (relations, constraints)
}

/// The sequence `separate` of the catalog of `ground`, called `name`.
fn counting(ground: Ground<'_>, name: &Name, separate: &Separate) -> Option<Relation> {
    let sequence = separate.sequence();
    let owner = separate.owner().and_then(|(rows, property)| {
        let source = Source::of(ground, rows)?;
        let column = source.found(std::iter::once(property))?.pop()?;
        Some(((source.id()?, column.number()), Tie::Loose))
    });
    let kind = Kind::of(separate.kind());
    let shape = Shape::Sequence(Sequence::new(kind, sequence.steps(), owner));
    let known = (Oid::since(sequence.version()?)?, ground.placed(name));
    Some(Relation::new(known, Vec::new(), shape))
}

impl<'c> Source<'c> {
    /// The table of `rows` in the catalog of `ground`.
    fn of(ground: Ground<'c>, rows: Rows) -> Option<Self> {
        let mut standing = ground.catalog.standing();
        let (_, table) = standing.find(|(other, _)| *other == rows)?;
        Some(Self {
            ground,
            rows,
            table,
        })
    }

    fn id(&self) -> Option<Oid> {
        Oid::of(Sort::Table, self.rows, 0)
    }

    fn placed(&self) -> Placed {
        self.ground.placed(&self.ground.catalog.called(self.rows))
    }

    /// What it is known by, and its name.
    fn known(&self) -> Option<(Oid, Placed)> {
        Some((self.id()?, self.placed()))
    }

    /// What `declared` is called.
    fn property(&self, declared: &Declared) -> String {
        let name = self.ground.catalog.property_called(declared.property());
        name.as_str().to_owned()
    }

    /// How many columns come before those that are declared.
    const fn before(&self) -> usize {
        match self.rows {
            Rows::Nodes(_) => 0,
            Rows::Edges(_) => ENDS.len(),
        }
    }

    /// The tables that the edges go from and to, where that is one each.
    fn ends(&self) -> Option<[Self; 2]> {
        let [(from, to)] = self.table.ends() else {
            return None;
        };
        let of = |label| Self::of(self.ground, Rows::Nodes(label));
        Some([of(*from)?, of(*to)?])
    }

    /// The columns that tell its rows apart.
    fn key(&self) -> Option<(&'c Key, Vec<Column>)> {
        let key = self.table.primary()?;
        Some((key, self.along(key.by())?))
    }

    /// Those of its columns that `by` goes by.
    fn along(&self, by: &By) -> Option<Vec<Column>> {
        self.found(by.properties())
    }

    /// Those of its columns that are for `properties`, in that order.
    fn found(&self, properties: impl Iterator<Item = PropertyId>) -> Option<Vec<Column>> {
        let columns = properties.map(|property| {
            let mut declared = self.declared();
            declared.find_map(|(column, of)| (of.property() == property).then_some(column))
        });
        columns.collect()
    }

    /// Its columns that are declared.
    fn declared(&self) -> impl Iterator<Item = (Column, &'c Declared)> + use<'c> {
        let source = *self;
        let columns = self.table.columns().iter().enumerate();
        columns.filter_map(move |(nth, declared)| {
            let kind = Kind::of(declared.kind());
            let number = nth.checked_add(source.before())?.checked_add(1)?;
            let number = i16::try_from(number).ok()?;
            let column = Column::new(number, source.property(declared), kind);
            let labels = Labels::of(declared.kind(), source.ground.types);
            let column = column.labelled(labels).needed(declared.need());
            let column = column.confined(source.ground.chain(declared.domain()));
            let filling = declared.own_filling();
            let filling = filling.and_then(|given| source.filling((nth, declared), given, &column));
            Some((column.filled(filling), declared))
        })
    }

    /// What a row has in `declared`, the `nth` column, that says nothing.
    fn filling(
        &self,
        (nth, declared): (usize, &Declared),
        given: Given<'_>,
        column: &Column,
    ) -> Option<Filling> {
        let says = match given {
            Given::Written(expression, written) => {
                column.said(expression, &self.ground.searched.expressed(written))?
            }
            Given::Number(giving) => {
                let sequence = declared.sequence(self.rows)?;
                let identity = match giving {
                    Giving::Refused => Identity::Always,
                    Giving::Identity => Identity::Default,
                    Giving::Free => return self.counted(nth, sequence),
                };
                return Some(Filling::Identity(identity, sequence.steps()));
            }
            Given::Next(sequence) => return self.counted(nth, sequence),
            Given::Uuid(uuids) => drawn(uuids).to_owned(),
            Given::Computed(clause) => {
                let says = self.ground.searched.expressed(clause.written());
                return Some(Filling::Computed(
                    Oid::of(Sort::Filling, self.rows, nth)?,
                    says,
                ));
            }
        };
        let id = Oid::of(Sort::Filling, self.rows, nth)?;
        Some(Filling::Default(id, says))
    }

    /// The next number of `sequence`, for the `nth` column.
    fn counted(&self, nth: usize, sequence: Counter) -> Option<Filling> {
        let placed = self
            .ground
            .placed(self.ground.catalog.sequence_called(sequence)?);
        let spoken = self.ground.searched.spoken(&placed);
        let says = format!("nextval({}::regclass)", literal(&spoken));
        let id = Oid::of(Sort::Filling, self.rows, nth)?;
        Some(Filling::Next(id, says, placed))
    }

    /// The columns that say the ends of an edge: each has the key of a row of
    /// the table that is there.
    fn linking(&self) -> Vec<Column> {
        if self.before() == 0 {
            return Vec::new();
        }
        let ends = self.ends();
        let columns = (1..).zip(ENDS).enumerate();
        let columns = columns.map(|(nth, (number, name))| {
            let end = ends.as_ref().and_then(|ends| ends.get(nth));
            let key = end.and_then(Self::key);
            let key = key.and_then(|(_, of)| of.into_iter().next());
            let column = key.map_or_else(
                || Column::new(number, name.to_owned(), Kind::one(Scalar::Int8)),
                |key| key.elsewhere(number, name.to_owned()),
            );
            column.needed(Need::Required)
        });
        columns.collect()
    }

    /// It, with its indexes and sequences.
    fn relations(&self) -> Option<Vec<Relation>> {
        let row = Oid::of(Sort::Row, self.rows, 0)?;
        let rows = Oid::of(Sort::Row, self.rows, 1)?;
        let own = self.declared().map(|(column, _)| column);
        let columns = self.linking().into_iter().chain(own).collect();
        let table = Relation::new(self.known()?, columns, Shape::Table(row, rows));
        let indexes = self.ground.catalog.each_index();
        let indexes = indexes.filter_map(|(id, index)| self.index(id, &index));
        let relations = std::iter::once(table).chain(indexes);
        Some(relations.chain(self.sequences()).collect())
    }

    /// `index`, which has the number `id`, if it is of this and in use.
    fn index(&self, id: IndexId, index: &Indexed) -> Option<Relation> {
        if !matches!(index.phase(), Phase::Building | Phase::Ready) {
            return None;
        }
        let end = match (index.carriers(), self.rows) {
            (Carriers::Nodes(label), Rows::Nodes(own)) if label == own => None,
            (Carriers::Edges(label), Rows::Edges(own)) if label == own => None,
            (Carriers::EdgesAt(End::From, label), Rows::Edges(own)) if label == own => Some(0),
            (Carriers::EdgesAt(End::To, label), Rows::Edges(own)) if label == own => Some(1),
            _ => return None,
        };
        let end = end.and_then(|end| self.linking().into_iter().nth(end));
        let end = end.map(|end| Along::kept(end, (Direction::Ascending, Nulls::Last)));
        let sorted = index.by().sorted().iter();
        let sorted = sorted.map(|sorted| self.gone_by(sorted));
        let sorted = sorted.collect::<Option<Vec<_>>>()?;
        let columns: Vec<_> = end.into_iter().chain(sorted).collect();
        let kept = self.table.primary().and_then(|key| self.keeper(key));
        let role = if kept == Some(id) {
            Role::Primary
        } else {
            Role::Other
        };
        let beside = self.found(index.by().beside().iter().copied())?;
        let all = columns.iter().map(|along| along.elsewhere(0));
        let all = all.chain(beside.iter().cloned());
        let own = (1..).zip(all);
        let own = own.map(|(nth, one)| one.elsewhere(nth, one.name().to_owned()));
        let own = own.collect();
        let known = (Oid::of_index(id)?, self.ground.placed(index.name()));
        let only = index.among(|only| self.ground.searched.expressed(only.written()));
        let index = Index::new(self.known()?, (columns, beside, only), role, index.clone());
        Some(Relation::new(known, own, Shape::Index(Box::new(index))))
    }

    /// What an index goes by that goes by `sorted`.
    fn gone_by(&self, sorted: &Sorted<IndexPart>) -> Option<Along> {
        let way = (sorted.direction, sorted.nulls);
        let clause = match &sorted.part {
            IndexPart::Property(property) => {
                let column = self.found(std::iter::once(*property))?.pop()?;
                return Some(Along::kept(column, way));
            }
            IndexPart::Computed(clause) => clause,
        };
        let named = self.placed().whole();
        let query = format!("SELECT {} FROM {named}", clause.written());
        let column = shown::returned(&query, self.ground)?.into_iter().next()?;
        let column = column.elsewhere(0, clause.called().to_owned());
        let says = self.ground.searched.expressed(&clause.term());
        Some(Along::computed(column, says, way))
    }

    /// The index that sees to `key`, by whatever name: there is one at most.
    fn keeper(&self, key: &Key) -> Option<IndexId> {
        let mut indexes = self.ground.catalog.each_index();
        let kept = indexes.find(|(_, index)| {
            let is_one = index.sharing() == key.sharing() && index.phase() == Phase::Ready;
            let is_so = is_one && index.carriers() == self.rows.carriers();
            is_so && index.plain().is_some_and(|by| by.is_as(key.by()))
        });
        kept.map(|(id, _)| id)
    }

    /// The sequences that are its own.
    fn sequences(&self) -> impl Iterator<Item = Relation> {
        let columns = self.declared().enumerate();
        columns.filter_map(|(nth, (column, declared))| {
            let tie = match declared.own_filling()? {
                Given::Number(Giving::Free) => Tie::Loose,
                Given::Number(Giving::Refused | Giving::Identity) => Tie::Fast,
                Given::Written(..) | Given::Uuid(_) | Given::Next(_) | Given::Computed(_) => {
                    return None;
                }
            };
            let of = (self.id()?, column.number());
            let own = declared.sequence(self.rows)?;
            let known = (
                Oid::of(Sort::Sequence, self.rows, nth)?,
                self.ground
                    .placed(self.ground.catalog.sequence_called(own)?),
            );
            let shape = Sequence::new(column.kind(), own.steps(), Some((of, tie)));
            let shape = Shape::Sequence(shape);
            Some(Relation::new(known, Vec::new(), shape))
        })
    }

    /// What its rows keep to.
    fn constraints(&self) -> Vec<Constraint> {
        let own = self.table.keys().iter().enumerate();
        let own = own.filter_map(|(nth, key)| {
            let rule = match key.rank() {
                Rank::Primary => Rule::Primary,
                Rank::Unique | Rank::Alone => Rule::Unique(key.sharing()),
            };
            let known = (
                Oid::of(Sort::Constraint, self.rows, nth)?,
                self.ground.own(key.name()),
            );
            let index = Oid::of_index(self.keeper(key)?)?;
            let columns = self.along(key.by())?;
            Some(Constraint::new(
                known,
                self.known()?,
                columns,
                (index, rule),
            ))
        });
        let references = self.table.references().iter().enumerate();
        let references = references.filter_map(|one| self.reference(one));
        let conditions = self.table.conditions().iter().enumerate();
        let conditions = conditions.filter_map(|one| self.condition(one));
        let own = own.chain(self.links()).chain(references);
        own.chain(conditions).collect()
    }

    /// What `reference`, the `nth` that it has, has its rows name.
    fn reference(&self, (nth, reference): (usize, &Reference)) -> Option<Constraint> {
        let other = Self::of(self.ground, Rows::Nodes(reference.to()))?;
        let mut keys = other.table.keys().iter();
        let by = keys.find(|key| key.by().has_all_of(reference.key()))?;
        let places = reference.key().properties().map(|property| {
            let mut key = (1..).zip(by.by().properties());
            key.find_map(|(place, one)| (one == property).then_some(place))
        });
        let places = places.collect::<Option<_>>()?;
        let rule = Rule::Refers {
            to: other.known()?,
            key: other.along(reference.key())?,
            by: Named::new(self.ground.own(by.name()), places),
            actions: reference.actions(),
            checked: reference.checked(),
        };
        let known = (
            Oid::of(Sort::Reference, self.rows, nth)?,
            reference.name().as_str().to_owned(),
        );
        let own = self.along(reference.by())?;
        let index = Oid::of_index(other.keeper(by)?)?;
        let constraint = Constraint::new(known, self.known()?, own, (index, rule));
        Some(constraint.binding(reference.binds()))
    }

    /// What `condition`, the `nth` that it has, has its rows meet.
    fn condition(&self, (nth, condition): (usize, &Condition)) -> Option<Constraint> {
        let known = (
            Oid::of(Sort::Condition, self.rows, nth)?,
            condition.name().as_str().to_owned(),
        );
        let columns = self.found(condition.says().properties())?;
        let written = condition.says().written();
        let rule = Rule::Checks(self.ground.searched.expressed(written));
        let constraint = Constraint::new(known, self.known()?, columns, (Oid::NONE, rule));
        Some(constraint.binding(condition.binds()))
    }

    /// What has the ends of its edges be rows of other tables.
    fn links(&self) -> impl Iterator<Item = Constraint> {
        let ends = self.ends().into_iter().flatten().enumerate();
        let columns = self.linking().into_iter();
        ends.zip(columns).filter_map(|((nth, end), column)| {
            let (by, key) = end.key()?;
            let index = Oid::of_index(end.keeper(by)?)?;
            let known = (
                Oid::of(Sort::Reference, self.rows, nth)?,
                format!("{}_{}_fkey", self.placed().name(), column.name()),
            );
            let rule = Rule::Refers {
                to: end.known()?,
                key,
                by: Named::new(self.ground.own(by.name()), vec![1]),
                actions: Actions {
                    on_delete: match self.table.orphan() {
                        Orphan::Holds => Action::Refuse,
                        Orphan::Goes => Action::Cascade,
                    },
                    on_update: Action::Refuse,
                },
                checked: Checked::Each,
            };
            let own = vec![column];
            Some(Constraint::new(known, self.known()?, own, (index, rule)))
        })
    }
}
