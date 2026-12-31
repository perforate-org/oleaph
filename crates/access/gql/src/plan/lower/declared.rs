//! Steps without what the tables of the graph answer beforehand.
//!
//! A pattern that says of each vertex what label it has says it again where an
//! edge table does: `(:Person)-[:KNOWS]->(b:Person)` finds no `b` but persons.
//! To look at the labels of each would cost more than the hop. Likewise persons
//! are as many as their keys are, and each vertex is told from the others
//! without a look at what it keeps.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::NodeLabel;
use leaph_gql::ast::AggregateFunc;

use crate::catalog::Catalog;
use crate::catalog::index::End;
use crate::plan::expr::{Expr, Fold, Labels};
use crate::plan::lower::tables::{Said, Told};
use crate::plan::{Along, Hop, Landing, Listed, Reach, Repeats, Slot, Step, Taken};

/// Steps, and what they go by that the tables say.
pub(super) struct Declared {
    pub steps: Vec<Step>,
    pub told: BTreeSet<Told>,
}

/// `steps`, which read a graph of `catalog`, without what its tables answer.
/// Those within others stay as they are.
pub(super) fn declared(steps: Vec<Step>, catalog: &Catalog) -> Declared {
    let mut seen = Carrying {
        said: Said(catalog),
        labels: BTreeMap::new(),
        told: BTreeSet::new(),
    };
    let steps = steps.into_iter().filter_map(|step| seen.step(step));
    let steps = steps.collect();
    Declared {
        steps,
        told: seen.told,
    }
}

/// What rows are known to have on their way.
struct Carrying<'c> {
    said: Said<'c>,
    /// The labels that the vertices in places of the rows carry.
    labels: BTreeMap<Slot, BTreeSet<NodeLabel>>,
    /// What a step may go by.
    told: BTreeSet<Told>,
}

impl Carrying<'_> {
    /// `step`, as much of it as is left to do.
    fn step(&mut self, mut step: Step) -> Option<Step> {
        if let Step::Filter(conditions) = &mut step {
            conditions.retain(|condition| !self.is_met(condition));
            if conditions.is_empty() {
                return None;
            }
        } else if let Step::Scan(slot, Listed::With(label)) | Step::Lookup(slot, label, ..) = &step
        {
            let _is_new = self.carries(*slot, *label);
        } else if let Step::Hop(hop) | Step::Along(hop, _) | Step::Near(hop, _) = &step {
            self.hop(hop);
        } else if let Step::Fold { folds, .. } = &mut step {
            for (_, fold) in folds {
                self.fold(fold);
            }
            self.labels.clear();
        } else if matches!(step, Step::Project(..) | Step::Combine { .. }) {
            self.labels.clear();
        }
        Some(step)
    }

    /// Notes that the vertex in `slot` carries `label`, and whether that is
    /// new.
    fn carries(&mut self, slot: Slot, label: NodeLabel) -> bool {
        self.labels.entry(slot).or_default().insert(label)
    }

    /// Whether `condition` is true of each row here; if not, it is from here
    /// on.
    fn is_met(&mut self, condition: &Expr) -> bool {
        let Expr::Labeled(of, Labels::Is(Some(label), _)) = condition else {
            return false;
        };
        let Expr::Bound(slot) = **of else {
            return false;
        };
        !self.carries(slot, *label)
    }

    /// Goes by what the edges of `hop` go between.
    fn hop(&mut self, hop: &Hop) {
        let (Taken::Of(label), Reach::One) = (&hop.taken, &hop.reach) else {
            return;
        };
        let (Landing::Fill(to) | Landing::Meet(to)) = hop.to;
        let [from, to] = match hop.along {
            Along::Out => [(hop.from, End::From), (to, End::To)],
            Along::In => [(hop.from, End::To), (to, End::From)],
            Along::Either | Along::Neither => return,
        };
        for (slot, end) in [from, to] {
            if let Some(carried) = self.said.label_at(*label, end) {
                let _is_new = self.carries(slot, carried);
                self.told.extend([Told::Carried(*label, end, carried)]);
            }
        }
    }

    /// Has `fold` count vertices where it counts what tells them apart.
    fn fold(&mut self, fold: &mut Fold) {
        if (fold.function, fold.repeats) != (AggregateFunc::Count, Repeats::Dropped) {
            return;
        }
        let Some(Expr::Property(of, property)) = &fold.value else {
            return;
        };
        let (Expr::Bound(slot), Some(property)) = (&**of, property.number) else {
            return;
        };
        let labels = self.labels.get(slot).into_iter().flatten();
        let mut labels = labels.filter(|label| self.said.tells_apart(**label, property));
        let Some(label) = labels.next().copied() else {
            return;
        };
        self.told.extend([Told::Apart(label, property)]);
        fold.value = Some(Expr::Bound(*slot));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use lara_graph::NodeLabel;

    use super::declared;
    use crate::catalog::Catalog;
    use crate::catalog::index::{End, Phase, Sharing};
    use crate::catalog::name::Name;
    use crate::catalog::table::Rows;
    use crate::catalog::table::alteration::tests::done;
    use crate::parsed::Parsed;
    use crate::plan::expr::{Expr, Labels};
    use crate::plan::lower::tables::Told;
    use crate::plan::lower::{Ending, Purpose};
    use crate::plan::{Listed, Slot, Step};

    #[test]
    fn a_label_that_a_vertex_is_known_to_carry_is_not_looked_at_again() {
        let slot = Slot::FIRST;
        let labeled = |number| {
            let label = Labels::Is(Some(NodeLabel::new(number)), None);
            Expr::Labeled(Box::new(Expr::Bound(slot)), label)
        };
        let scan = Step::Scan(slot, Listed::With(NodeLabel::new(1)));
        let left = |conditions| {
            let steps = vec![scan.clone(), Step::Filter(conditions)];
            format!("{:?}", declared(steps, &Catalog::default()).steps)
        };
        assert_eq!(left(vec![labeled(1)]), format!("{:?}", [&scan]));
        let other = [&scan, &Step::Filter(vec![labeled(2)])];
        assert_eq!(left(vec![labeled(1), labeled(2)]), format!("{other:?}"));
        assert_eq!(left(vec![labeled(2), labeled(2)]), format!("{other:?}"));
    }

    #[test]
    fn a_plan_says_what_it_goes_by_of_the_tables() {
        let people = "CREATE TABLE person (id INT PRIMARY KEY)";
        let (catalog, rows) = done(&Catalog::default(), people);
        let key = catalog.table(rows).unwrap().primary().unwrap().clone();
        let of = (rows.carriers(), key.by().clone());
        let (catalog, index) = catalog.index(key.name(), of, Sharing::One).unwrap();
        let catalog = catalog.advance(index, Phase::Ready).unwrap();
        let links = "CREATE EDGE TABLE knows (FROM person TO person)";
        let (catalog, edges) = done(&catalog, links);
        let (Rows::Nodes(person), Rows::Edges(knows)) = (rows, edges) else {
            panic!("vertices, and edges between them");
        };
        let id = catalog.property(&Name::new("id").unwrap()).unwrap();
        let ends = [End::From, End::To].map(|end| Told::Carried(knows, end, person));
        for (text, told) in [
            (
                "MATCH (p:person) RETURN COUNT(DISTINCT p.id) AS n",
                vec![Told::Apart(person, id)],
            ),
            (
                "MATCH (a:person)-[:knows]->(b:person) RETURN b.id",
                ends.to_vec(),
            ),
            ("MATCH (p:person) RETURN p.id", vec![]),
        ] {
            let parsed = Parsed::gql(text).unwrap();
            let lowered =
                parsed.answered(Purpose::Read(Ending::Result), &catalog, &BTreeMap::new());
            let (lowered, _) = lowered.unwrap();
            assert_eq!(lowered.told, told.into_iter().collect(), "{text}");
        }
    }
}
