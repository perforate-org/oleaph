//! What someone is allowed once something of the graph is called otherwise.
//!
//! Permits go by names. So that each allows what it did, they change with
//! those: what is of a label or a column by its name before is of it by its
//! name now. A permit of something else that was called so, which is not there
//! any more, goes: it is none of what has the name now.

use std::mem::discriminant;

use super::condition::{Leg, Proviso, Tip, Trail};
use super::{Allowed, Extent, Permit, Selected};
use crate::catalog::name::Name;

/// Another name for a label or for a column of a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recall {
    /// The label, or that of the table, by its name before.
    of: Selected,
    now: Now,
}

/// What is called otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Now {
    /// The label, which is called this.
    Label(Name),
    /// The column with the first of these names, which has the second.
    Column([Name; 2]),
}

impl Recall {
    /// The label of what is selected by `of` is called `now`.
    #[must_use]
    pub const fn label(of: Selected, now: Name) -> Self {
        let now = Now::Label(now);
        Self { of, now }
    }

    /// The first of `names` is the second for a column of what is selected by
    /// `of`.
    pub(crate) const fn column(of: Selected, names: [Name; 2]) -> Self {
        let now = Now::Column(names);
        Self { of, now }
    }

    /// What `allowed` is by the names that there are now.
    pub(super) fn all(&self, allowed: &Allowed) -> Allowed {
        let permits = allowed.iter();
        let permits = permits.flat_map(|permit| [self.permit(permit), self.beside(permit)]);
        permits.flatten().collect()
    }

    /// `permit` by the names now; `None` when it was of something else that had
    /// one of them.
    fn permit(&self, permit: &Permit) -> Option<Permit> {
        let of = match &permit.of {
            Selected::Nodes(name) => Selected::Nodes(self.named(Selected::Nodes, name)?),
            Selected::Edges(name) => Selected::Edges(self.named(Selected::Edges, name)?),
            all @ (Selected::AllNodes | Selected::AllEdges) => all.clone(),
        };
        let right = match permit.right.extent() {
            Some((kind, Extent::Property(name))) => {
                kind(Extent::Property(self.property(&permit.of, name)?))
            }
            Some((_, Extent::All)) | None => permit.right.clone(),
        };
        let when = match &permit.when {
            Some(when) => Some(self.condition(&permit.of, when)?),
            None => None,
        };
        Some(Permit { of, right, when })
    }

    /// What allows of the column what `permit`, which is of all labels, did by
    /// its name before.
    fn beside(&self, permit: &Permit) -> Option<Permit> {
        let Now::Column([before, now]) = &self.now else {
            return None;
        };
        let all = match self.of {
            Selected::Nodes(_) => Selected::AllNodes,
            Selected::Edges(_) => Selected::AllEdges,
            Selected::AllNodes | Selected::AllEdges => return None,
        };
        let (kind, extent) = permit.right.extent()?;
        let is_it = permit.of == all && matches!(extent, Extent::Property(name) if name == before);
        is_it.then(|| Permit::new(self.of.clone(), kind(Extent::Property(now.clone()))))
    }

    /// The label called `name` of the kind that `kind` selects, by its name now.
    fn named(&self, kind: fn(Name) -> Selected, name: &Name) -> Option<Name> {
        let of = kind(name.clone());
        match &self.now {
            Now::Label(now) if of == self.of => Some(now.clone()),
            Now::Label(now) if now == name && discriminant(&of) == discriminant(&self.of) => None,
            Now::Label(_) | Now::Column(_) => Some(name.clone()),
        }
    }

    /// The property called `name` of what is selected by `of`, by its name now.
    fn property(&self, of: &Selected, name: &Name) -> Option<Name> {
        match &self.now {
            Now::Column([before, now]) if *of == self.of => {
                if name == before {
                    Some(now.clone())
                } else {
                    (name != now).then(|| name.clone())
                }
            }
            Now::Label(_) | Now::Column(_) => Some(name.clone()),
        }
    }

    /// `when`, which is to be so of what is selected by `of`, by the names now.
    fn condition(&self, of: &Selected, when: &Proviso) -> Option<Proviso> {
        let trail = |trail: &Trail| {
            let legs = trail.legs().iter().map(|leg| {
                Some(Leg {
                    edge: self.named(Selected::Edges, &leg.edge)?,
                    heading: leg.heading,
                    to: self.named(Selected::Nodes, &leg.to)?,
                })
            });
            let end = trail.legs().last()?;
            let end = Selected::Nodes(end.to.clone());
            trail.renamed(legs.collect::<Option<_>>()?, |name| {
                self.property(&end, name)
            })
        };
        let tip = |tip: &Tip| {
            let far = Selected::Nodes(tip.label.clone());
            let label = self.named(Selected::Nodes, &tip.label)?;
            tip.renamed(label, |name| self.property(&far, name))
        };
        when.renamed(|name| self.property(of, name), trail, tip)
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;

    use super::{Extent, Leg, Name, Permit, Proviso, Recall, Selected, Trail};
    use crate::Right;
    use crate::catalog::permit::Allowed;
    use crate::catalog::permit::condition::{Comparison, Heading, Test, Tip};

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    fn nodes(text: &str) -> Selected {
        Selected::Nodes(name(text))
    }

    fn edges(text: &str) -> Selected {
        Selected::Edges(name(text))
    }

    fn see(of: Selected) -> Permit {
        Permit::new(of, Right::See)
    }

    fn read(of: Selected, property: &str) -> Permit {
        Permit::new(of, Right::Read(Extent::Property(name(property))))
    }

    /// That `property` is 1.
    fn one(property: &str) -> Test {
        Test::new(name(property), Comparison::Equal, &Value::Int64(1)).unwrap()
    }

    /// To see `of` where `own` of it is 1.
    fn own(of: Selected, own: &str) -> Permit {
        let when = Proviso::new(vec![one(own)], None).unwrap();
        see(of).when(when).unwrap()
    }

    /// To see what an `edge` leads from to a `to` whose `last` is 1.
    fn led([edge, to, last]: [&str; 3]) -> Permit {
        let leg = Leg {
            edge: name(edge),
            heading: Heading::Onward,
            to: name(to),
        };
        let trail = Trail::new(vec![leg], vec![one(last)]).unwrap();
        let when = Proviso::new(vec![one("x")], Some(trail)).unwrap();
        see(nodes("other")).when(when).unwrap()
    }

    /// To have there be an edge `e` from an `x` to a `to`, whose `last` is 1.
    fn to([to, last]: [&str; 2]) -> Permit {
        let tip = |label, tests| {
            Some(Tip {
                label: name(label),
                tests,
            })
        };
        let ends = [tip("x", vec![one("x")]), tip(to, vec![one(last)])];
        let when = Proviso::between(vec![one("x")], ends).unwrap();
        let create = Right::Create(Extent::All);
        Permit::new(edges("e"), create).when(when).unwrap()
    }

    /// Holds that what is allowed by `before` is by `after` once `recall` is so.
    fn becomes(recall: &Recall, before: &[Permit], after: &[Permit]) {
        let allowed: Allowed = before.iter().cloned().collect();
        let wanted: Allowed = after.iter().cloned().collect();
        assert_eq!(allowed.recalled(recall), wanted);
    }

    #[test]
    fn a_permit_goes_with_the_label_that_it_is_of() {
        let recall = Recall::label(nodes("a"), name("b"));
        becomes(
            &recall,
            &[
                see(nodes("a")),
                read(nodes("a"), "a"),
                own(nodes("a"), "a"),
                led(["a", "a", "a"]),
                see(Selected::AllNodes),
                see(edges("a")),
                see(edges("b")),
            ],
            &[
                see(nodes("b")),
                read(nodes("b"), "a"),
                own(nodes("b"), "a"),
                led(["a", "b", "a"]),
                see(Selected::AllNodes),
                see(edges("a")),
                see(edges("b")),
            ],
        );
        let of_edges = Recall::label(edges("a"), name("b"));
        becomes(
            &of_edges,
            &[see(nodes("a")), see(edges("a")), led(["a", "a", "a"])],
            &[see(nodes("a")), see(edges("b")), led(["b", "a", "a"])],
        );
    }

    #[test]
    fn a_permit_of_all_labels_allows_a_column_by_both_of_its_names() {
        let recall = Recall::column(nodes("a"), [name("x"), name("y")]);
        let before = [
            read(Selected::AllNodes, "x"),
            read(Selected::AllEdges, "x"),
            read(Selected::AllNodes, "z"),
        ];
        let [nodes_x, edges_x, nodes_z] = before.clone();
        let after = [nodes_x, edges_x, nodes_z, read(nodes("a"), "y")];
        becomes(&recall, &before, &after);
    }

    #[test]
    fn a_permit_of_what_was_called_so_before_goes() {
        let recall = Recall::label(nodes("a"), name("b"));
        becomes(
            &recall,
            &[see(nodes("b")), read(nodes("b"), "x"), led(["e", "b", "x"])],
            &[],
        );
        let of_edges = Recall::label(edges("a"), name("b"));
        becomes(&of_edges, &[see(edges("b")), led(["b", "a", "x"])], &[]);
        let of_column = Recall::column(nodes("a"), [name("x"), name("y")]);
        let gone = [
            read(nodes("a"), "y"),
            own(nodes("a"), "y"),
            led(["e", "a", "y"]),
        ];
        becomes(&of_column, &gone, &[]);
    }

    #[test]
    fn a_permit_goes_with_the_column_that_it_is_of() {
        let recall = Recall::column(nodes("a"), [name("x"), name("y")]);
        becomes(
            &recall,
            &[
                read(nodes("a"), "x"),
                read(nodes("a"), "z"),
                read(nodes("b"), "x"),
                read(edges("a"), "x"),
                own(nodes("a"), "x"),
                own(nodes("b"), "x"),
                led(["e", "a", "x"]),
                led(["e", "b", "x"]),
            ],
            &[
                read(nodes("a"), "y"),
                read(nodes("a"), "z"),
                read(nodes("b"), "x"),
                read(edges("a"), "x"),
                own(nodes("a"), "y"),
                own(nodes("b"), "x"),
                led(["e", "a", "y"]),
                led(["e", "b", "x"]),
            ],
        );
    }

    #[test]
    fn who_reads_a_property_of_all_reads_the_column_by_its_new_name() {
        let names = || [name("x"), name("y")];
        let nodes_and_edges = [
            read(Selected::AllNodes, "x"),
            read(Selected::AllEdges, "x"),
            read(Selected::AllNodes, "z"),
        ];
        for of in [nodes("a"), edges("a")] {
            let mut after = nodes_and_edges.to_vec();
            after.push(read(of.clone(), "y"));
            let recall = Recall::column(of, names());
            becomes(&recall, &nodes_and_edges, &after);
            let other = [read(Selected::AllNodes, "z")];
            becomes(&recall, &other, &other);
        }
        let nodes_only = Recall::column(nodes("a"), names());
        let of_edges = [read(Selected::AllEdges, "x")];
        becomes(&nodes_only, &of_edges, &of_edges);
        let edges_only = Recall::column(edges("a"), names());
        let of_nodes = [read(Selected::AllNodes, "x")];
        becomes(&edges_only, &of_nodes, &of_nodes);
    }

    #[test]
    fn who_may_do_something_with_a_column_may_by_its_new_name() {
        let recall = Recall::column(nodes("a"), [name("x"), name("y")]);
        for kind in [Right::Create, Right::Update, Right::Select] {
            let may = |of, property| Permit::new(of, kind(Extent::Property(name(property))));
            let all = Permit::new(nodes("a"), kind(Extent::All));
            becomes(
                &recall,
                &[
                    all.clone(),
                    may(nodes("a"), "x"),
                    may(nodes("b"), "x"),
                    may(Selected::AllNodes, "x"),
                ],
                &[
                    all,
                    may(nodes("a"), "y"),
                    may(nodes("b"), "x"),
                    may(Selected::AllNodes, "x"),
                ],
            );
            becomes(&recall, &[may(nodes("a"), "y")], &[]);
        }
        let delete = Permit::new(nodes("a"), Right::Delete);
        let same = std::slice::from_ref(&delete);
        becomes(&recall, same, same);
    }

    #[test]
    fn what_an_edge_ends_at_goes_by_its_new_name() {
        let of_label = Recall::label(nodes("a"), name("b"));
        becomes(&of_label, &[to(["a", "x"])], &[to(["b", "x"])]);
        becomes(&of_label, &[to(["b", "x"])], &[]);
        let of_column = Recall::column(nodes("a"), [name("x"), name("y")]);
        becomes(&of_column, &[to(["a", "x"])], &[to(["a", "y"])]);
        becomes(&of_column, &[to(["b", "x"])], &[to(["b", "x"])]);
        becomes(&of_column, &[to(["a", "y"])], &[]);
    }
}
