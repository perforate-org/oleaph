//! Holding rows against those that they name, and doing what is to be done
//! where one goes that others name.
//!
//! What a statement writes is looked at when it is over. That may have more
//! rows written, which is looked at in turn, until there is none. Only then is
//! it seen whether all that is named is there.

use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::BoxFuture;
use oleaph_data::{PropertyId, Record};
use oleaph_graph::GlobalVertexId;

use super::conform::conform;
use super::seek::{Sought, check, find};
use super::{Assigned, Doomed, Triggers, assign_all, kept};
use crate::catalog::Catalog;
use crate::catalog::table::Rows;
use crate::catalog::table::constraint::reference::{Action, Reference};
use crate::catalog::table::constraint::timing::Timed;
use crate::catalog::table::rules::{Breach, Why};
use crate::plan::lower;
use crate::run::Broken;
use crate::run::eval::constant;
use crate::run::eval::known::Known;
use crate::run::facts::naming::{Owed, Party, Same, Through};
use crate::run::facts::{Facts, Held, Turned};
use crate::run::fault::Fault;
use crate::run::graph::Graph;

/// What becomes of the rows that name something that is no more.
#[derive(Debug, Clone)]
enum Then {
    /// They are not to be there.
    Stop,
    /// They go.
    Go,
    /// They have these values.
    Have(Assigned),
}

/// What is done where rows name something that is no more.
#[derive(Debug, Clone, Copy)]
enum Heed {
    /// What their table says.
    Actions,
    /// Nothing: whoever wrote it all has done that.
    Nothing,
}

/// Something that rows named and that is no more.
struct Lost {
    through: Through,
    /// How they named it.
    reference: Reference,
    same: Same,
    then: Then,
}

/// Has all that was written since the last time keep to the tables, and what
/// names some of it follow. What a transaction may leave until its end is
/// owed then.
pub(in crate::run) async fn follow<G: Graph>(
    known: &mut Known<'_, G>,
) -> Result<(), Broken<G::Error>> {
    let mut owed = Owed::default();
    loop {
        conform(known).await?;
        let turned = known.facts_mut().turned();
        if turned.is_empty() {
            break;
        }
        let lost = lost(known.facts_mut(), (&turned, Heed::Actions), &mut owed)?;
        carry_on(known, &lost).await?;
    }
    check(known, owed.all()).await
}

/// Nothing, unless what was written, which is all there is to it, leaves
/// something that is not as the tables say.
pub(super) async fn confirm<G: Graph>(known: &mut Known<'_, G>) -> Result<(), Broken<G::Error>> {
    conform(known).await?;
    let turned = known.facts_mut().turned();
    let mut owed = Owed::default();
    let _none = lost(known.facts_mut(), (&turned, Heed::Nothing), &mut owed)?;
    check(known, owed.all()).await?;
    conclude(known).await
}

/// Nothing, unless something is not as it is to be now that all is over.
pub(in crate::run) fn conclude<'k, G: Graph>(
    known: &'k mut Known<'_, G>,
) -> BoxFuture<'k, Result<(), Broken<G::Error>>> {
    let owed = known.facts_mut().due();
    Box::pin(check(known, owed))
}

/// Has references wait as `timed` says from here on. Those that do not any more
/// are held against what was written now.
pub(crate) async fn heed<G: Graph>(
    known: &mut Known<'_, G>,
    timed: &Timed,
) -> Result<(), Broken<G::Error>> {
    let owed = known.facts_mut().heed_timed(timed);
    check(known, owed).await
}

/// Nothing, unless one of `vertices`, which were there before what is declared of
/// them, names something by a new reference of the table of `rows` that is not
/// there.
pub(super) async fn hold<G: Graph>(
    known: &mut Known<'_, G>,
    rows: Rows,
    vertices: impl Iterator<Item = GlobalVertexId>,
) -> Result<(), Broken<G::Error>> {
    let facts = known.facts();
    let unproven = facts.unproven(rows);
    if unproven.is_empty() {
        return Ok(());
    }
    let mut owed = Owed::default();
    for held in vertices.map(|vertex| facts.held(vertex)) {
        for (through, reference) in &unproven {
            if let Some(same) = naming(rows, reference, held.as_ref())? {
                owed.owe(*through, same, Party::Naming);
            }
        }
    }
    check(known, owed.all()).await
}

/// What rows named that is no more after `turned`, and that something is to be
/// done about, as `heed` says. What is to be there is added to `owed`, or left to
/// be owed in `facts` until all is over.
fn lost(
    facts: &mut Facts,
    (turned, heed): (&[Turned], Heed),
    owed: &mut Owed,
) -> Result<Vec<Lost>, Fault> {
    let mut lost = Vec::new();
    for (through, reference) in facts.references() {
        let mut left = Vec::new();
        let is_put_off = facts.is_put_off(through, &reference);
        let mut owe = |same, side| {
            if is_put_off {
                facts.owe(through, same, side);
            } else {
                owed.owe(through, same, side);
            }
        };
        for one in turned {
            if let Some(same) = one.names(through.0, &reference)? {
                owe(same, Party::Naming);
            }
            let Some(same) = one.leaves(&reference)? else {
                continue;
            };
            // One that is no row of the table any more is as good as gone.
            let carries = |(labels, _): &&Held| labels.contains(&reference.to());
            let is = one.is.as_ref().filter(carries);
            let actions = reference.actions();
            let action = match heed {
                Heed::Actions => is.map_or(actions.on_delete, |_| actions.on_update),
                Heed::Nothing => Action::Refuse,
            };
            if matches!(action, Action::Refuse | Action::Default) {
                // The default may be the same that they say of themselves.
                owe(same.clone(), Party::Named);
            }
            left.push((same, action, is));
        }
        for (same, action, is) in left {
            let then = match (action, is) {
                (Action::Refuse, _) => continue,
                (Action::Restrict, _) => Then::Stop,
                (Action::Cascade, None) => Then::Go,
                (Action::Cascade, Some((_, record))) => Then::Have(moved(&reference, record)),
                (Action::Null, _) => {
                    let by = reference.by().properties();
                    Then::Have(by.map(|property| (property, None)).collect())
                }
                (Action::Default, _) => Then::Have(defaults(facts, through.0, &reference)?),
            };
            lost.push(Lost {
                through,
                reference: reference.clone(),
                same,
                then,
            });
        }
    }
    Ok(lost)
}

impl Turned {
    /// What it names by `reference` that it did not name before, if it is one of
    /// `rows`.
    fn names(&self, rows: Rows, reference: &Reference) -> Result<Option<Same>, Fault> {
        let was = naming(rows, reference, self.was.as_ref())?;
        let is = naming(rows, reference, self.is.as_ref())?;
        Ok(is.filter(|is| !was.is_some_and(|was| was.is_as(is))))
    }

    /// What rows may have named it by, by `reference`, and may not any more.
    fn leaves(&self, reference: &Reference) -> Result<Option<Same>, Fault> {
        let was = named(reference, self.was.as_ref())?;
        let is = named(reference, self.is.as_ref())?;
        Ok(was.filter(|was| !is.is_some_and(|is| is.is_as(was))))
    }
}

/// What a vertex that is `held` names by `reference`, if it is one of `rows`.
fn naming(rows: Rows, reference: &Reference, held: Option<&Held>) -> Result<Option<Same>, Fault> {
    match (rows, held) {
        (Rows::Nodes(label), Some((labels, record))) if labels.contains(&label) => {
            Ok(Same::of(reference.by(), record)?)
        }
        _ => Ok(None),
    }
}

/// What rows may name a vertex by that is `held`, by `reference`.
fn named(reference: &Reference, held: Option<&Held>) -> Result<Option<Same>, Fault> {
    match held {
        Some((labels, record)) if labels.contains(&reference.to()) => {
            Ok(Same::of(reference.key(), record)?)
        }
        Some(_) | None => Ok(None),
    }
}

/// What rows have that name by `reference` what keeps `record` now.
fn moved(reference: &Reference, record: &Record) -> Assigned {
    let both = reference
        .by()
        .properties()
        .zip(reference.key().properties());
    let both = both.map(|(own, other)| (own, record.get(other).map(<[u8]>::to_vec)));
    both.collect()
}

/// What a row of the table of `rows` has in the columns of `reference` that says
/// nothing of them.
fn defaults(facts: &Facts, rows: Rows, reference: &Reference) -> Result<Assigned, Fault> {
    let catalog = Catalog::default();
    let default = |property: PropertyId| {
        let Some(preset) = facts.preset(rows, property) else {
            return Ok((property, None));
        };
        let value = lower::preset(preset, &catalog, &BTreeMap::new());
        let value = value.map_err(|_| Fault::NotKept)?;
        Ok((property, kept(&constant(&value)?)?))
    };
    reference.by().properties().map(default).collect()
}

/// Does with the rows that name what is `lost` what is to be done, all found
/// before any is written.
async fn carry_on<G: Graph>(
    known: &mut Known<'_, G>,
    lost: &[Lost],
) -> Result<(), Broken<G::Error>> {
    let sought = lost.iter().filter_map(|lost| {
        let Rows::Nodes(label) = lost.through.0 else {
            return None;
        };
        let named = (label, lost.reference.by());
        Some(match lost.then {
            Then::Stop => Sought::one(named, &lost.same),
            Then::Go | Then::Have(_) => Sought::all(named, &lost.same),
        })
    });
    let found = find(known, &sought.collect::<Vec<_>>()).await?;
    let mut going = BTreeSet::new();
    let mut having: BTreeMap<GlobalVertexId, Assigned> = BTreeMap::new();
    for (one, rows) in lost.iter().zip(found) {
        let (table, place) = one.through;
        match &one.then {
            Then::Stop if rows.is_empty() => {}
            Then::Stop => {
                let held = one.same.kept(one.reference.key()).map_err(Fault::from)?;
                let breach = Breach::new(table, Why::Named(place)).of(held);
                return Err(Fault::Breach(breach).into());
            }
            Then::Go => going.extend(rows),
            Then::Have(assigned) => {
                for row in rows {
                    let having = having.entry(row).or_default();
                    having.extend(assigned.clone());
                }
            }
        }
    }
    having.retain(|vertex, _| !going.contains(vertex));
    let is_had = having.is_empty() || assign_all(known, &having).await?;
    let is_gone = going.is_empty() || {
        let doomed = Doomed::bare(going);
        doomed.delete(known, Triggers::Fire).await?.is_empty()
    };
    if is_had && is_gone {
        return Ok(());
    }
    // A trigger had one stay that names what is no more.
    let mut left = lost.iter().filter(|one| !matches!(one.then, Then::Stop));
    left.next().map_or(Ok(()), |one| {
        let (table, place) = one.through;
        Err(Fault::Breach(Breach::new(table, Why::Named(place))).into())
    })
}
